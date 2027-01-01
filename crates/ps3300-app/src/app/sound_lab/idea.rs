//! A local sketch from words to three independent PSU-3301 envelopes.
//! No agent request, MIDI or audio work happens while sketching.
pub(super) mod xy;
use super::*;
use ps3300_core::curves::{self, Curve, EM_ATTACK, EM_DECAY, EM_RELEASE};
use ps3300_mcp::{
    Ps3300McpServer,
    idea::{Invitation, Proposal},
};

#[derive(Clone, Copy, Debug, PartialEq)]
struct Color {
    hz: f64,
    attack: f64,
    release: f64,
}

fn color(word: &str) -> Option<Color> {
    // Creative targets. The repo's measured curves turn these into knob positions.
    let (hz, attack, release) = match word {
        "glass" | "glassy" | "crystal" | "bright" | "ice" => (7200., 12., 350.),
        "velvet" | "warm" | "soft" | "mellow" => (1600., 260., 650.),
        "dust" | "wood" | "wooden" | "pluck" => (2450., 14., 55.),
        "fog" | "mist" | "slow" | "cloud" | "pad" => (2900., 950., 900.),
        "shadow" | "dark" | "deep" => (850., 140., 390.),
        "brass" | "gold" | "bold" => (5100., 48., 145.),
        _ => return None,
    };
    Some(Color {
        hz,
        attack,
        release,
    })
}

#[derive(Default)]
struct Words<'a> {
    colors: Vec<Color>,
    used: Vec<&'a str>,
    extra: Vec<&'a str>,
    wide: bool,
    negative: bool,
}

fn parse(text: &str) -> Words<'_> {
    let mut words = Words::default();
    for word in text
        .split(|c: char| !c.is_alphanumeric() && c != '\'' && c != '’')
        .filter(|s| !s.is_empty())
    {
        let lower = word.to_ascii_lowercase();
        match lower.as_str() {
            "a" | "an" | "the" | "into" | "to" | "and" | "then" | "with" | "like" | "from" => {
                continue;
            }
            "wide" | "detuned" => words.wide = true,
            "no" | "not" | "without" | "avoid" | "never" | "don't" | "don’t" => {
                words.negative = true
            }
            _ => match color(&lower) {
                Some(c) if words.colors.len() < 3 => words.colors.push(c),
                _ => {
                    words.extra.push(word);
                    continue;
                }
            },
        }
        words.used.push(word);
    }
    words
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Choice {
    Keep,
    Sketch,
    Map,
    #[default]
    Reply,
}

// Only musician-authored settings can be pinned. Neither live bytes nor
// invitation state, map readings, or agent responses belong in a draft.
#[derive(Clone, PartialEq, Eq)]
struct Draft {
    text: String,
    anchor: Option<usize>,
    protected: [bool;3],
    reverse: bool,
    together: bool,
    // Which panel plays the onset, bridge and sustained roles, respectively.
    order: [usize; 3],
    key: u8,
}

impl Default for Draft {
    fn default() -> Self {
        Self {
            text: "Glass into velvet".into(),
            key: 60,
            order: [0, 1, 2],
            anchor: None,
            protected: [false;3],
            reverse: false,
            together: false,
        }
    }
}

impl Draft {
    fn keeps(&self,i:usize)->bool {self.protected[i] || self.anchor==Some(i)}

    fn modes(&self) -> [Envelope; 3] {
        std::array::from_fn(|i| {
            if self.keeps(i) {
                Envelope::Keep
            } else if self.together {
                Envelope::AttackRelease
            } else {
                Envelope::Full
            }
        })
    }

    fn summary(&self) -> String {
        let order = if self.together {
            "Layer".to_owned()
        } else {
            self.order.map(|i| UNITS[i]).join(" then ")
        };
        let direction = if self.reverse {
            " · reversed colors"
        } else {
            ""
        };
        let mut anchor = self.anchor.map_or_else(String::new, |i| format!(" · hold {}", UNITS[i]));
        for (i,name) in UNITS.iter().enumerate(){if self.protected[i]{anchor.push_str(&format!(" · hold {name}"));}}
        format!("{}\nKey {} · {order}{direction}{anchor}", self.text, self.key)
    }
}

#[derive(Default)]
pub(super) struct Sketch {
    draft: Draft,
    pins: [Option<Draft>; 3],
    previous: Option<Draft>,
    invitation: Option<Invitation>,
    offer: Option<Box<Review>>,
    choices: [Choice; 3],
    share_readings: bool,
    message: String,
}

// The invitation pins both the patch and the text. Calculate the two designs
// once per accepted reply instead of inverting the curves on every frame.
struct Review {
    cue: String,
    original: SemanticPatch,
    agent: Design,
    local: Option<Design>,
}

// This is the already delivered response. No new ticket, deadline, consent
// or permission to submit a second proposal accompanies a local remix.
pub(super) struct Remix {
    offer: Box<Review>,
    choices: [Choice; 3],
}

impl Sketch {
    fn prepare_review(&mut self, proposal: Proposal, live: &HardwarePatch) {
        self.offer = Some(Box::new(Review {
            original: SemanticPatch::from_hardware(live),
            agent: self.agent_design(&proposal, live),
            local: self.draft.design(&parse(&self.draft.text), live),
            cue: proposal.listen,
        }));
    }

    pub(super) fn take_finder_text(&mut self, text: &str, protect: [bool;3]) {
        self.previous = Some(self.draft.clone());
        self.draft = Draft { text: text.to_owned(), protected: protect, ..Default::default() };
        self.message.clear();
        self.share_readings = false;
    }

    pub(super) fn review_pending(&self) -> bool {
        self.invitation.is_some() || self.offer.is_some()
    }

    pub(super) fn withdraw(&mut self) {
        self.invitation = None;
        self.share_readings = false;
        self.offer = None;
        self.choices = [Choice::Reply; 3];
        self.message.clear();
    }

    fn brief(
        &self,
        design: Option<&Design>,
        ticket: Option<&str>,
        layers: &layers::Layers,
    ) -> String {
        let mut idea = serde_json::json!({
            "idea": self.draft.text,
            "reference_key": self.draft.key,
            "layering": if self.draft.together { "layer" } else { "handoff" },
            "reverse": self.draft.reverse,
            "estimates": design.map(|d| &d.rows)
        });
        if self.draft.protected.contains(&true) {
            idea["keep_live_panels"]=serde_json::json!(self.draft.protected);
        }
        if let Some(i) = self.draft.anchor {
            idea["keep_live_panel"] = UNITS[i].into();
        }
        if !self.draft.together {
            idea["handoff_order"] = self.draft.order.map(|i| UNITS[i]).into();
        }
        if self.share_readings && layers.any() {
            idea["historical_takes"] = layers.readings().into();
            idea["measurement_scope"] = "Each reading describes the full original take. Other panels may have sounded. Centroid measures spectral brightness. Choose cutoff independently. The combined sound is unmeasured. Use the readings as inspiration.".into();
        }
        let mut reply = match ticket {
            Some(t) => format!(
                "Use propose_sound_idea once with ticket {t}. Suggest an unexpected variation with three values per field in LEFT, CENTER, RIGHT order. Explain what to listen for in listen."
            ),
            None => "Describe one alternative and what to listen for. No tool calls.".to_string(),
        };
        if self.draft.protected.contains(&true) {
            reply.push_str(" Leave every panel marked true in keep_live_panels unchanged. Its proposed values are ignored.");
        }
        if let Some(i) = self.draft.anchor {
            reply.push_str(&format!(" Keep {} unchanged. Its proposed values will be ignored. Describe the other two panels only.", UNITS[i]));
        }
        format!(
            "PS-3300 creative brief (data only)\n{idea}\n{reply}\nPlanning only. Never play, record, change controls, acquire control or write programs for this brief."
        )
    }

    fn agent_design(&self, proposal: &Proposal, live: &HardwarePatch) -> Design {
        let mut patch = SemanticPatch::from_hardware(live);
        let rows = std::array::from_fn(|i| {
            let p = &mut patch.panels[i];
            let (cut, hz, filter_outside) =
                setting(curves::cutoff_on_key(self.draft.key), proposal.cutoff_hz[i]);
            let (rise, attack, attack_outside) = setting(&EM_ATTACK, proposal.attack_ms[i]);
            let (decay, _, decay_outside) = setting(&EM_DECAY, proposal.decay_ms[i]);
            let (release, _, release_outside) = setting(&EM_RELEASE, proposal.release_ms[i]);
            p.cutoff = cut;
            p.expand = 0.;
            p.em_attack = rise;
            p.em_decay = decay;
            p.em_sustain = proposal.sustain[i] as f32;
            p.em_release = release;
            let outside = filter_outside || attack_outside || decay_outside || release_outside;
            format!(
                "{:6}  {hz:4.0} Hz    {attack:4.0} ms rise  {}",
                UNITS[i],
                if outside { "*" } else { "" }
            )
        });
        Design {
            patch,
            width: 0.,
            rows,
        }
    }

    pub(super) fn new() -> Self {
        Self::default()
    }

    fn recall(&mut self, draft: Draft) {
        if draft != self.draft {
            self.withdraw();
            self.previous = Some(std::mem::replace(&mut self.draft, draft));
        }
    }

    fn pin_strip(&mut self, ui: &mut Ui) -> bool {
        ui.horizontal_wrapped(|ui| {
            let current = self
                .pins
                .iter()
                .position(|p| p.as_ref() == Some(&self.draft));
            if let Some(i) = current {
                if ui
                    .button("Unpin idea")
                    .on_hover_text("Free this slot and keep editing the current idea.")
                    .clicked()
                {
                    self.pins[i] = None;
                }
            } else {
                let free = self.pins.iter().position(Option::is_none);
                if ui
                    .add_enabled(
                        free.is_some() && !self.draft.text.trim().is_empty(),
                        egui::Button::new("Pin idea"),
                    )
                    .on_hover_text("Keep the words, key, timing, colors and live panel choice for this session.")
                    .on_disabled_hover_text(
                        "Enter an idea or recall a pin and unpin it to free a slot.",
                    )
                    .clicked()
                    && let Some(i) = free
                {
                    self.pins[i] = Some(self.draft.clone());
                }
            }
            for i in 0..3 {
                let button =
                    egui::Button::new(format!("Pin {}", i + 1)).selected(current == Some(i));
                let response = ui.add_enabled(self.pins[i].is_some(), button);
                if let Some(draft) = &self.pins[i]
                    && response
                        .on_hover_ui(|ui| {
                            ui.label(draft.summary());
                        })
                        .clicked()
                {
                    self.recall(draft.clone());
                }
            }
            if ui
                .add_enabled(
                    self.previous.as_ref().is_some_and(|d| d != &self.draft),
                    egui::Button::new("Swap back"),
                )
                .on_hover_ui(|ui| {
                    if let Some(previous) = &self.previous {
                        ui.label(previous.summary());
                    }
                })
                .clicked()
                && let Some(previous) = self.previous.take()
            {
                self.recall(previous);
            }
            self.pins.iter().any(Option::is_some) && ui.button("Pins to XY").on_hover_text("Review empty XY corners for your local sketches.").clicked()
        }).inner
    }
}

struct Design {
    patch: SemanticPatch,
    width: f32,
    rows: [String; 3],
}

fn setting(curve: &Curve, target: f64) -> (f32, f64, bool) {
    let s = curve.inverse_on_grid(target);
    let (_, k) = curve.quantize(s.knob);
    (
        k as f32,
        curve.forward(k).value,
        s.range != curves::Range::Measured,
    )
}

impl Draft {
    fn design(&self, words: &Words, live: &HardwarePatch) -> Option<Design> {
        if words.negative {
            return None;
        }
        let a = *words.colors.first()?;
        let b = *words.colors.last()?;
        let mid = if words.colors.len() == 3 {
            words.colors[1]
        } else {
            Color {
                hz: (a.hz * b.hz).sqrt(),
                attack: (a.attack * b.attack).sqrt(),
                release: (a.release * b.release).sqrt(),
            }
        };
        let mut colors = [a, mid, b];
        if self.reverse {
            colors.reverse();
        }
        let mut patch = SemanticPatch::from_hardware(live);
        let rows = std::array::from_fn(|i| {
            let p = &mut patch.panels[i];
            if self.keeps(i) {
                return format!("{:6}  Live panel unchanged", UNITS[i]);
            }
            let c = colors[i];
            let role = self.order.iter().position(|&panel| panel == i).unwrap_or(i);
            let attack = if self.together {
                c.attack
            } else {
                [12., 160., 800.][role]
            };
            let (cutoff, hz, outside) = setting(curves::cutoff_on_key(self.key), c.hz);
            let (rise, ms, _) = setting(&EM_ATTACK, attack);
            p.cutoff = cutoff;
            p.em_attack = rise;
            p.em_release = setting(&EM_RELEASE, c.release).0;
            // With EXPAND high, reducing cutoff can silence the voice.
            p.expand = 0.;
            if !self.together {
                p.em_decay = setting(&EM_DECAY, [450., 1500., 2500.][role]).0;
                p.em_sustain = [0., 0.28, 0.72][role];
            }
            format!(
                "{:6}  {:4.0} Hz{}    {:4.0} ms rise",
                UNITS[i],
                hz,
                if outside { "*" } else { " " },
                ms
            )
        });
        Some(Design {
            patch,
            width: if words.wide { 5. } else { 0. },
            rows,
        })
    }
}

impl Design {
    // An attack-time ruler only. No synthesized audio or guessed waveform.
    fn ruler(patch: &SemanticPatch, ui: &mut Ui) {
        let compact = ui.ctx().content_rect().height() < 700.;
        let height = if compact { 75. } else { 99. };
        let (rect, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::hover());
        let pen = ui.painter();
        let left = rect.left() + 64.;
        let span = (rect.width() - 92.).max(1.);
        let x = |ms: f32| left + span * (ms / 1200.).clamp(0., 1.);
        for ms in [0, 300, 600, 900, 1200] {
            let at = x(ms as f32);
            pen.vline(
                at,
                rect.top()..=rect.bottom() - 22.,
                Stroke::new(1., SILK_DIM.gamma_multiply(0.4)),
            );
            pen.text(
                Pos2::new(at, rect.bottom() - 4.),
                Align2::CENTER_BOTTOM,
                format!("{ms}"),
                FontId::monospace(10.),
                SILK_SOFT,
            );
        }
        for (i, p) in patch.panels.iter().enumerate() {
            let y = rect.top() + (i as f32 + 0.5) * if compact { 17. } else { 25. } + 0.5;
            let color = PANEL_COLORS[i];
            let end = x(EM_ATTACK.forward(f64::from(p.em_attack)).value as f32);
            pen.text(
                Pos2::new(rect.left(), y),
                Align2::LEFT_CENTER,
                UNITS[i],
                FontId::monospace(11.),
                color,
            );
            pen.line_segment(
                [Pos2::new(left, y), Pos2::new(end, y)],
                Stroke::new(3., color),
            );
            pen.circle_filled(Pos2::new(end, y), 4., color);
        }
    }
}

impl Lab {
    pub(super) fn remix_reply(&mut self) {
        let (Some(remix), Some(_)) = (self.remix.take(), &self.reviewed) else { return };
        self.sketch.withdraw();
        self.sketch.invitation = self.reviewed.take();
        self.sketch.offer = Some(remix.offer);
        self.sketch.choices = remix.choices;
        self.clear();
        self.active = [true, false, true];
        self.page = Page::Idea;
    }

    pub(super) fn ideas(
        &mut self,
        ui: &mut Ui,
        live: &HardwarePatch,
        server: Option<&Ps3300McpServer>,
        engine: &Engine,
    ) {
        let sketch = &mut self.sketch;
        if let Some(invite) = &sketch.invitation {
            if !server.is_some_and(|s| invite.current(s.engine(), live)) {
                sketch.withdraw();
                sketch.message = "Invitation expired or instrument changed. Invite again.".into();
            } else if sketch.offer.is_none()
                && let Some(reply) = invite.receive()
            {
                sketch.prepare_review(reply, live);
            }
        }
        if let Some(offer) = &sketch.offer {
            let mut patch = offer.agent.patch;
            let mut rows = offer.agent.rows.each_ref().map(String::as_str);
            let local = &offer.local;
            ui.colored_label(AGENT_AMBER, "ASSISTANT IDEA   /   REVIEW ONLY");
            ui.label(format!("Your idea   {}", sketch.draft.text));
            ui.label(format!("Assistant cue   {}", offer.cue));
            let mut modes = [Envelope::Full; 3];
            egui::Grid::new("idea-sources")
                .spacing([12., 3.])
                .show(ui, |ui| {
                    for (i, choice) in sketch.choices.iter_mut().enumerate() {
                        ui.colored_label(PANEL_COLORS[i], UNITS[i]);
                        let layer = self.layers.at(i);
                        if sketch.draft.keeps(i) {
                            *choice = Choice::Keep;
                            ui.colored_label(VFD_CYAN, "Anchor · live");
                        } else {
                            ui.selectable_value(choice, Choice::Keep, "Keep live");
                            ui.add_enabled_ui(local.is_some(), |ui| {
                                ui.selectable_value(choice, Choice::Sketch, "My sketch");
                            })
                            .response
                            .on_disabled_hover_text("Use a recognized color in your idea first.");
                            ui.selectable_value(choice, Choice::Reply, "Assistant");
                            if self.layers.any() {
                                ui.add_enabled_ui(layer.is_some(), |ui| {
                                    ui.selectable_value(choice, Choice::Map, "Map")
                                        .on_hover_ui(|ui| {
                                            ui.monospace(
                                                layer.map_or("No assigned take", |l| &l.label),
                                            );
                                        });
                                });
                            }
                        }
                        ui.end_row();
                        match (*choice, local, layer) {
                            (Choice::Sketch, Some(d), _) => {
                                patch.panels[i] = d.patch.panels[i];
                                rows[i] = &d.rows[i];
                                if sketch.draft.together {
                                    modes[i] = Envelope::AttackRelease;
                                }
                            }
                            (Choice::Map, _, Some(layer)) => {
                                patch.panels[i] = layer.knobs;
                                rows[i] = &layer.label;
                            }
                            (Choice::Reply, _, _) => {}
                            _ => {
                                patch.panels[i] = offer.original.panels[i];
                                rows[i] = match i {
                                    0 => "LEFT    Live panel unchanged",
                                    1 => "CENTER  Live panel unchanged",
                                    _ => "RIGHT   Live panel unchanged",
                                };
                                modes[i] = Envelope::Keep;
                            }
                        }
                    }
                });
            egui::Frame::new()
                .fill(VFD_BG)
                .inner_margin(7.)
                .show(ui, |ui| {
                    ui.colored_label(VFD_CYAN, "ESTIMATED ATTACK   /   ms");
                    Design::ruler(&patch, ui);
                    for (i, row) in rows.iter().enumerate() {
                        if sketch.choices[i] == Choice::Map {
                            ui.monospace(format!("{:6}  {row}", UNITS[i]));
                        } else {
                            ui.monospace(*row);
                        }
                    }
                    if rows.iter().any(|s| s.contains('*')) {
                        ui.label("* A target exceeds the measured range");
                    }
                });
            if sketch.choices.contains(&Choice::Map) {
                ui.label("Arrows show original centroid and attack. Map keeps saved EXPAND. Sketch and Assistant set EXPAND to zero.");
            } else {
                ui.label("Selected layers use cutoff and envelope settings with EXPAND at zero. Pitch, mixer and wiring stay as set.");
            }
            let active = modes.map(|m| m != Envelope::Keep);
            let (review, discard) = ui
                .horizontal(|ui| {
                    let review = ui
                        .add_enabled(
                            active.contains(&true),
                            egui::Button::new("Review on panels"),
                        )
                        .clicked();
                    let discard = ui.button("Discard reply").clicked();
                    (review, discard)
                })
                .inner;
            if review {
                let sketch_choices = sketch.choices;
                let invite = sketch.invitation.take();
                let remix = sketch.offer.take().map(|offer| Remix { offer, choices: sketch_choices });
                sketch.withdraw();
                self.clear();
                self.reviewed = invite;
                self.remix = remix;
                self.active = active;
                let labels = sketch_choices.map(|c| match c {
                    Choice::Keep => "Live",
                    Choice::Sketch => "Sketch",
                    Choice::Reply => "Assistant",
                    Choice::Map => "Map",
                });
                self.source = Some((labels.join(" / "), patch));
                self.idea_source = Some(modes);
                self.page = Page::Panels;
            } else if discard {
                sketch.withdraw();
            }
            return;
        }
        // Avoid copying the input every frame when no shared state can go stale.
        let before =
            (sketch.invitation.is_some() || sketch.share_readings || !sketch.message.is_empty())
                .then(|| sketch.draft.clone());
        let compact = ui.ctx().content_rect().height() < 700.;
        if compact {
            ui.colored_label(
                VFD_CYAN,
                "SOUND IDEA   /   Up to three colors. Add wide for detune.",
            );
        } else {
            ui.colored_label(VFD_CYAN, "SOUND IDEA   /   THREE LAYERS");
            ui.label("Type up to three colors in order. Add wide for detune.");
        }
        if sketch.pin_strip(ui) {
            self.page = Page::PinPad(PadOrigin::Ideas);
            return;
        }
        let mut phrase = egui::TextEdit::singleline(&mut sketch.draft.text)
            .char_limit(240)
            .desired_width(ui.available_width())
            .hint_text("Glass into velvet")
            .show(ui);
        if std::mem::take(&mut self.focus_phrase) {
            use egui::text::{CCursor, CCursorRange};
            phrase.response.request_focus();
            phrase.state.cursor.set_char_range(Some(CCursorRange::two(
                CCursor::new(0), CCursor::new(sketch.draft.text.chars().count()),
            )));
            phrase.state.store(ui.ctx(), phrase.response.id);
        }
        let enter = phrase.response.lost_focus()
            && ui.input(|i| i.key_pressed(Key::Enter) && i.modifiers.is_none());
        phrase.response.response.on_hover_text("Press Enter for a silent panel preview.");
        ui.horizontal_wrapped(|ui| {
            for name in ["Glass into velvet", "Wood into fog", "Shadow brass wide"] {
                if ui.button(name).clicked() {
                    sketch.draft.text = name.into();
                    sketch.draft.reverse = false;
                    sketch.draft.together = false;
                    sketch.draft.order = [0, 1, 2];
                }
            }
        });

        ui.horizontal(|ui| {
            ui.selectable_value(&mut sketch.draft.together, false, "Handoff");
            ui.selectable_value(&mut sketch.draft.together, true, "Layer");
            ui.checkbox(&mut sketch.draft.reverse, "Reverse colors");
            let key = ui.label("Key");
            ui.add(egui::DragValue::new(&mut sketch.draft.key).range(48..=96))
                .labelled_by(key.id);
        });
        if sketch.draft.together {
            ui.label("Each color keeps its own attack and the live sustain.");
        } else {
            ui.horizontal_wrapped(|ui| {
                if ui.button("Rotate timing").on_hover_text("Move the first voice to the end. Colors and pitch stay on their panels.").clicked() {
                    sketch.draft.order.rotate_left(1);
                }
                if ui.button("Flip timing").on_hover_text("Swap the first and last voices.").clicked() {
                    sketch.draft.order.reverse();
                }
                let roles = sketch.draft.order.map(|i| {
                    if sketch.draft.keeps(i) { "Live" } else { UNITS[i] }
                });
                ui.colored_label(VFD_CYAN, RichText::new(roles.join(" → ")).monospace())
                    .on_hover_text("The first voice fades, the middle voice bridges, the last voice sustains. Live leaves that role to the unchanged live panel.");
            });
        }
        ui.horizontal_wrapped(|ui| {
            if sketch.draft.protected.contains(&true) {
                ui.label("Protected in Find");
                for (i,name) in UNITS.iter().enumerate(){if sketch.draft.protected[i]{ui.colored_label(PANEL_COLORS[i],*name);}}
                if ui.button("Clear protection").clicked(){sketch.draft.protected=[false;3];}
                return;
            }
            ui.label("Keep live").on_hover_text("Choose one panel to leave untouched. The other two follow the idea.");
            ui.selectable_value(&mut sketch.draft.anchor, None, "None");
            for (i, unit) in UNITS.iter().enumerate() {
                ui.selectable_value(&mut sketch.draft.anchor, Some(i), *unit);
            }
        });
        if before.is_some_and(|d| d != sketch.draft) {
            sketch.withdraw();
        }
        let words = parse(&sketch.draft.text);
        if words.negative {
            ui.colored_label(
                WARN_ORANGE,
                "Use positive words for a local sketch. Keep exclusions in the brief for the assistant.",
            );
        } else if words.colors.is_empty() {
            ui.label("Try glass, velvet, wood, fog, shadow or brass.");
        } else {
            ui.label(format!("Local controls   {}", words.used.join(" · ")));
        }
        if !words.extra.is_empty() {
            ui.colored_label(
                WARN_ORANGE,
                format!("Brief only   {}", words.extra.join(" ")),
            );
        }
        let design = sketch.draft.design(&words, live);
        let direction = if sketch.draft.reverse {
            "Reversed"
        } else {
            "Idea"
        };
        let label = format!("{direction} · {}", words.used.join(" · "));
        if self.layers.any() {
            ui.add_enabled_ui(sketch.invitation.is_none(), |ui| {
                ui.checkbox(&mut sketch.share_readings, "Include selected map readings in brief")
                    .on_hover_ui(|ui| {
                        ui.label("Shares original centroid, attack, key, hold, varied panel and destination only.");
                        for (i, unit) in UNITS.iter().enumerate() {
                            if let Some(layer) = self.layers.at(i) {
                                ui.monospace(format!("{unit} {}", layer.label));
                            }
                        }
                    });
            });
        }
        let ready = !sketch.draft.text.trim().is_empty();
        let (preview, trio) = ui.horizontal_wrapped(|ui| {
            let preview = ui.add_enabled(design.is_some(), egui::Button::new("Preview on panels")).clicked();
            if ui.add_enabled(ready, egui::Button::new("Copy brief")).on_hover_text("Text only, for an assistant. No reply invitation.").clicked() {
                ui.ctx().copy_text(sketch.brief(design.as_ref(), None, &self.layers));
                sketch.message = "Text copied. Paste it into your assistant's chat.".into();
            }
            if let Some(server) = server.filter(|s| s.profile().lists("propose_sound_idea")) {
                if sketch.invitation.is_some() {
                    if ui.button("Cancel invitation").clicked() {
                        sketch.withdraw();
                        sketch.message = "Invitation cancelled.".into();
                    }
                } else if ui.add_enabled(ready, egui::Button::new("Invite reply")).on_hover_text("Copy a brief for one MCP reply in the next ten minutes. No audio or panel change.").clicked() {
                    match server.idea_desk().invite(server.engine(), live) {
                        Ok(invite) => {
                            ui.ctx().copy_text(sketch.brief(design.as_ref(), Some(invite.ticket()), &self.layers));
                            sketch.invitation = Some(invite);
                            sketch.message.clear();
                        }
                        Err(reason) => sketch.message = reason.into(),
                    }
                }
            }
            let trio = ui.add_enabled(design.is_some(), egui::Button::new("Try 3"))
                .on_hover_text("Compare this sketch and two variations on a silent XY pad. Keeps your pins and closes any invitation.")
                .on_disabled_hover_text("Enter a positive color idea first.")
                .clicked();
            (preview, trio)
        }).inner;
        if trio {
            self.pin_pad = Some(xy::Pad::trio(&sketch.draft, engine));
            self.page = Page::PinPad(PadOrigin::Ideas);
            return;
        }
        if sketch.invitation.is_some() {
            ui.colored_label(AGENT_AMBER, "Brief copied. Paste it into a connected assistant's chat. Keep this page open for one reply within 10 minutes.");
        } else if !sketch.message.is_empty() {
            ui.label(&sketch.message);
        } else if !compact {
            ui.label("Local word matching. No notes or settings sent.");
        }
        if let Some(d) = &design {
            egui::Frame::new()
                .fill(VFD_BG)
                .stroke(Stroke::new(1., SILK_DIM))
                .inner_margin(7.)
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.colored_label(VFD_CYAN, "FILTER CUTOFF   /   ATTACK   •   ESTIMATES");
                    Design::ruler(&d.patch, ui);
                    for row in &d.rows {
                        ui.monospace(row);
                    }
                    if d.rows.iter().any(|s| s.contains('*')) {
                        ui.label("* Outside measured range");
                    }
                });
            if sketch.draft.protected.contains(&true) {
                ui.label("Protected panels stay live. Other panels use zero EXPAND.");
            } else if let Some(i) = sketch.draft.anchor {
                ui.label(format!("{} stays live. Other panels use zero EXPAND.", UNITS[i]));
            } else if compact {
                ui.label("Silent preview. EXPAND to zero. Mixer stays as set.");
            } else {
                ui.label("Estimated rise time in ms from measured knob curves. EXPAND goes to zero on all panels. Mixer stays as set.");
            }
            if d.width != 0. && !sketch.draft.protected.contains(&true) {
                ui.label(match sketch.draft.anchor {
                    Some(0) => "Detune   RIGHT +5 cents",
                    Some(2) => "Detune   LEFT −5 cents",
                    _ => "Detune   LEFT −5 cents   /   RIGHT +5 cents",
                });
            }
            for (i, unit) in UNITS.iter().enumerate() {
                if !d.patch.mixer.channel_on(i) || d.patch.mixer.channel_volume(i) == 0. {
                    ui.colored_label(
                        WARN_ORANGE,
                        format!("{unit} is muted. Its layer will stay silent."),
                    );
                }
            }
        }
        if (preview || enter) && let Some(d) = design {
            let modes = sketch.draft.modes();
            self.clear();
            self.active = modes.map(|m| m != Envelope::Keep);
            self.source = Some((label, d.patch));
            self.idea_source = Some(modes);
            self.width = d.width;
            self.page = Page::Panels;
        }
    }
}

#[cfg(test)]
impl Ps3300App {
    pub(crate) fn test_idea_inbox(&mut self) {
        self.guard_server = Some(Ps3300McpServer::with_hub(
            None,
            self.engine.clone(),
            ps3300_core::preset::PresetLibrary::new(ps3300_core::test_dir::fresh("fake-inbox")),
            std::sync::Arc::new(ps3300_audio::AudioHub::new()),
        ));
    }

    pub(crate) fn test_measurement_brief(&self) -> serde_json::Value {
        let brief = self.lab.sketch.brief(None, None, &self.lab.layers);
        serde_json::from_str(brief.lines().nth(1).unwrap()).unwrap()
    }

    pub(crate) fn test_idea_session(&self) -> Ps3300McpServer {
        self.guard_server.as_ref().unwrap().new_session()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn recalling_drafts_swaps_unsaved_edits_without_restoring_consent() {
        let mut s = Sketch::new();
        s.draft.key = 72;
        s.draft.reverse = true;
        let pinned = s.draft.clone();
        s.pins[2] = Some(pinned.clone());
        s.draft.text = "clouds moving above a harbor".into();
        s.draft.key = 55;
        s.draft.reverse = false;
        s.draft.together = true;
        s.draft.order = [2, 0, 1];
        let unsaved = s.draft.clone();
        s.share_readings = true;
        s.recall(pinned.clone());
        assert!(s.draft == pinned);
        assert!(!s.share_readings);
        let previous = s.previous.take().unwrap();
        s.recall(previous);
        assert!(s.draft == unsaved);
        assert!(s.previous.as_ref() == Some(&pinned));
        assert!(s.pins[2].as_ref() == Some(&pinned));
        assert!(!s.share_readings);
    }

    #[test]
    fn local_idea_never_guesses_exclusions_or_unknown_colors() {
        let s = Draft::default();
        let live = HardwarePatch::default();
        for text in [
            "not glass",
            "without brass",
            "don't use fog",
            "wide",
            "moonlight",
        ] {
            assert!(s.design(&parse(text), &live).is_none());
        }
        let words = parse("GLASS into velvet, wide under moonlight");
        assert_eq!(words.extra, ["under", "moonlight"]);
        assert!(words.wide);
        assert_eq!(words.colors.len(), 2);
    }

    #[test]
    fn every_handoff_order_preserves_colors_and_moves_only_attack_decay_and_sustain() {
        let mut s = Draft::default();
        let live = HardwarePatch::default();
        let original = s.design(&parse(&s.text), &live).unwrap().patch;
        let mut seen = std::collections::BTreeSet::new();
        for _ in 0..2 {
            for _ in 0..3 {
                let mut expected = original;
                for (role, panel) in s.order.into_iter().enumerate() {
                    let src = original.panels[role];
                    let dst = &mut expected.panels[panel];
                    dst.em_attack = src.em_attack;
                    dst.em_decay = src.em_decay;
                    dst.em_sustain = src.em_sustain;
                }
                let actual = s.design(&parse(&s.text), &live).unwrap().patch;
                assert_eq!(actual, expected);
                assert!(seen.insert(s.order));
                s.order.rotate_left(1);
            }
            s.order.reverse();
        }
        assert_eq!(seen.len(), 6);
    }

    #[test]
    fn handoff_reverses_color_without_reversing_time_or_changing_the_mixer() {
        let mut s = Draft::default();
        let live = HardwarePatch::default();
        let a = s.design(&parse(&s.text), &live).unwrap();
        assert!(a.patch.panels[0].cutoff > a.patch.panels[2].cutoff);
        assert!(a.patch.panels[0].em_attack < a.patch.panels[1].em_attack);
        assert!(a.patch.panels[1].em_attack < a.patch.panels[2].em_attack);
        s.reverse = true;
        let b = s.design(&parse(&s.text), &live).unwrap();
        assert_eq!(a.patch.panels[0].cutoff, b.patch.panels[2].cutoff);
        assert_eq!(a.patch.panels[0].em_attack, b.patch.panels[0].em_attack);
        assert_eq!(b.patch.mixer, SemanticPatch::from_hardware(&live).mixer);
        assert_eq!(b.width, 0.);
    }
}

#[test]
fn finder_keeps_two_panels_in_sketch_and_agent_review(){
    let mut s=Sketch::default();
    s.take_finder_text("Warm",[false,true,true]);
    let live=HardwarePatch::default();
    let plan=s.draft.design(&parse("Warm"),&live).unwrap();
    let start=SemanticPatch::from_hardware(&live);
    for i in [1,2]{
        assert!(s.draft.keeps(i));
        assert_eq!(s.draft.modes()[i],Envelope::Keep);
        assert_eq!(plan.patch.panels[i], start.panels[i]);
    }
}
