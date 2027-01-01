//! The front panel's own controls as tools, on their own router (`panel_router`), joined to the
//! main one in `server.rs`: program_change, pull_edit_buffer, send_edit_buffer, set_speaker_saver,
//! compare_with_stored (A/B), morph_xy and capture_corner (the XY pad), select_midi_port and
//! unplug_cord. The workstation window has had each of these as a button; here an agent, and the
//! window's own session, reach them through the same router as every other tool.
//!
//! Each one changes the synth only through the engine call the window's button makes, so the
//! engine's copy of the synth's edit buffer (the one the worker keeps from every dump and every
//! CC) follows each of them: a program change drops it and reads the new program's edit buffer, a
//! pull replaces it with the reply, a send replaces it with the dump sent, and every other change
//! goes out as CCs, which the worker applies to it.
//!
//! The speaker saver is the one control an agent may move one way only: on, at any time and
//! without control, since it only lowers volumes; off is refused unless the call comes from the
//! window's own session.

use std::time::{Duration, Instant};

use ps3300_core::hardware::ProgramSlot;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::schemars::{self, JsonSchema};
use rmcp::{ErrorData, tool, tool_router};
use serde::Deserialize;
use serde_json::json;

use crate::server::{Ps3300McpServer, Use, fail, ok};

/// How long program_change and pull_edit_buffer wait for the synth's edit buffer to arrive.
const READ_WAIT: Duration = Duration::from_secs(2);

/// Same order as raw_ccs. Only mapped continuous controls have low bits.
/// Read the incoming image itself, before a later CC can update the worker's copy.
fn ten_bit_readback(image: &ps3300_midi::ProgramImage) -> serde_json::Value {
    use ps3300_core::hardware::CcTarget;
    let row = |target| {
        (0..=127u8).filter_map(|cc| image.ten_bit(target, cc).map(|x| (cc.to_string(), x)))
            .collect::<std::collections::BTreeMap<_, _>>()
    };
    let panels = [0, 1, 2].map(|p| row(CcTarget::Panel(p)));
    json!({ "panels": panels, "mixer": row(CcTarget::Mixer) })
}

/// The corners of the XY pad, in the order the engine keeps them.
const CORNERS: [&str; 4] = ["A", "B", "C", "D"];

pub(crate) fn captured_corners(captured: [bool; 4]) -> Vec<&'static str> {
    CORNERS.into_iter().zip(captured).filter_map(|(name, kept)| kept.then_some(name)).collect()
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProgramChangeParams {
    /// The stored program to select, "A-01" to "P-16", e.g. "B-03". The synth loads it into its edit buffer.
    pub slot: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SendEditBufferParams {
    /// Must be true, to show that overwriting the synth's edit buffer, knob moves made on the synth included, is meant.
    pub confirm: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SetSpeakerSaverParams {
    /// true turns the speaker saver on: it caps mixer volumes when PEAK and RESONANCE are extreme and clamps the live
    /// patch at once. false turns it off, which only the person at the workstation window may do.
    pub on: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CompareWithStoredParams {
    /// "stored" shows the stored patch (the last one loaded or saved) in place of the live one, keeping the live
    /// cords; "live" brings the live patch back.
    pub show: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct MorphXyParams {
    /// Across the pad, 0.0 to 1.0: 0 is the A and C side, 1 the B and D side.
    pub x: f32,
    /// Down the pad, 0.0 to 1.0: 0 is the top (A, B), 1 the bottom (C, D).
    pub y: f32,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CaptureCornerParams {
    /// The corner of the XY pad to keep the live sound in: "A" (top left), "B" (top right), "C" (bottom left) or
    /// "D" (bottom right).
    pub corner: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SelectMidiPortParams {
    /// Part of the MIDI port's name, matched without regard to case (e.g. "PS-3300"), or "auto" to let the
    /// workstation find the synth's port itself.
    pub port: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UnplugCordParams {
    /// The cord's id as get_synth_status_and_patch lists it under virtual_cables, e.g. "cable-3". Only that cord is
    /// unplugged; the others stay.
    pub cord: String,
}

#[tool_router(router = panel_router, vis = "pub(crate)")]
impl Ps3300McpServer {
    /// program_change's description in full, served under the guide's Tool details.
    pub(crate) const PROGRAM_CHANGE_DETAILS: &str = "Select a stored program on the synth, as the window's program \
        buttons do: a bank select and a program change. The synth loads that program into its edit buffer, so the copy of \
        the edit buffer kept here is dropped and the synth is asked for the new one; its reply becomes the live patch as \
        one undo step. The call waits up to 2 s for that reply and says whether it came (edit_buffer_read); until it \
        does, a slot write and an armed audition are refused. Refused when the synth is not connected, when another \
        session has control, or when the slot is not A-01 to P-16. A running hold_beating_drone job stops first (named \
        under stopped_drone). Writes no program slot.";

    #[tool(
        description = "Select a stored program on the synth (bank select and program change), as the window's program \
            buttons do. The synth's new edit buffer is read back and becomes the live patch as one undo step; the call \
            waits up to 2 s for it and says whether it came (edit_buffer_read). Refused when the synth is not connected \
            or another session has control. A running hold_beating_drone job stops first. Writes no program slot. Full \
            rules: the guide's Tool details.",
        annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = true, open_world_hint = false)
    )]
    async fn program_change(&self, params: Parameters<ProgramChangeParams>) -> Result<CallToolResult, ErrorData> {
        self.mark("program_change");
        let p = params.0;
        let Some(slot) = ProgramSlot::parse(p.slot.trim()) else {
            return fail(format!("\"{}\" is not a program slot; use A-01 to P-16. No program was selected", p.slot));
        };
        let engine = self.engine().clone();
        if !engine.status().connection.is_connected() {
            return fail(format!("the synth is not connected, so {} was not selected", slot.label()));
        }
        if let Err(e) = self.free_controls(&format!("program {}", slot.label()), |_, _| true) {
            return fail(e);
        }
        if let Err(e) = self.admit(Use::Edit) {
            return fail(e);
        }
        let stopped_drone = match self.yield_drone("program_change", &crate::beat_tools::every_pitch_field()).await {
            Ok(why) => why,
            Err(e) => return fail(e),
        };
        let yours = self.before_a_change();
        if let Err(e) = engine.program_change(slot) {
            return fail(format!("{} was not selected: {e}", slot.label()));
        }
        self.now_changed(yours);
        let until = Instant::now() + READ_WAIT;
        while engine.program_change_pending().is_some() && Instant::now() < until {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let read = engine.program_change_pending().is_none();
        let mut v = json!({
            "program": slot.label(),
            "edit_buffer_read": read,
            "live_patch_name": engine.live_patch().metadata.name,
        });
        if !read {
            v["note"] = json!(format!(
                "the synth's edit buffer had not arrived after {} s; the live patch follows it when it does",
                READ_WAIT.as_secs()
            ));
        }
        if let Some(why) = stopped_drone {
            v["stopped_drone"] = json!(why);
        }
        ok(v)
    }

    /// pull_edit_buffer's description in full, served under the guide's Tool details.
    pub(crate) const PULL_EDIT_BUFFER_DETAILS: &str = "Ask the synth for its edit buffer, as the window's PULL does. \
        The reply replaces the live patch as one undo step, so knob moves made on the synth's own panel come in, and \
        undo_or_redo brings the earlier live patch back. The reply also becomes the copy of the edit buffer kept here, \
        which every later dump and 10-bit write is built on. ten_bit reports continuous controls from this reply, \
        keyed by decimal CC in panels [LEFT, CENTER, RIGHT] and mixer. Values run from 0 to 1023. controls_changed \
        counts only CC changes. Compare readings on the same route_generation. A route change during PULL invalidates \
        the comparison. The call waits up to 2 s for the reply and is refused, \
        with the live patch unchanged, when none comes. Refused when another session has control. A running \
        hold_beating_drone job stops first (named under stopped_drone).";

    #[tool(
        description = "Ask the synth for its edit buffer, as the window's PULL does: the reply replaces the live patch \
            as one undo step, so knob moves made on the synth come in, and undo_or_redo brings the earlier patch back. \
            Waits up to 2 s for the reply; refused, with nothing changed, when none comes or another session has \
            control. Full rules: the guide's Tool details.",
        annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = true, open_world_hint = false)
    )]
    async fn pull_edit_buffer(&self) -> Result<CallToolResult, ErrorData> {
        self.mark("pull_edit_buffer");
        let engine = self.engine().clone();
        if let Err(e) = self.admit(Use::Edit) {
            return fail(e);
        }
        let route = engine.route_generation();
        let changed = || {
            tracing::warn!("pull_edit_buffer: MIDI route changed during the read");
            fail("The MIDI route changed during PULL. Check the destination and read again before comparing controls.")
        };
        let stopped_drone = match self.yield_drone("pull_edit_buffer", &crate::beat_tools::every_pitch_field()).await {
            Ok(why) => why,
            Err(e) => return fail(e),
        };
        if engine.route_generation() != route {
            return changed();
        }
        let before = engine.live_patch();
        let asked = Instant::now();
        if let Err(e) = engine.try_request_current_dump() {
            return fail(format!("the synth was not asked for its edit buffer: {e}. The live patch is unchanged"));
        }
        let until = asked + READ_WAIT;
        let reply = loop {
            if engine.route_generation() != route {
                return changed();
            }
            if let Some(dump) = engine.last_edit_buffer_dump().filter(|d| d.received_at >= asked) {
                break dump;
            }
            if Instant::now() >= until {
                return fail(format!(
                    "the synth did not send its edit buffer within {} s. The live patch is unchanged; check the MIDI connection",
                    READ_WAIT.as_secs()
                ));
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        let Some((None, image)) = ps3300_midi::sysex::dump_image(&reply.raw) else {
            tracing::warn!("pull_edit_buffer: could not decode the received edit buffer");
            return fail("Could not read continuous controls from the edit buffer. Read it again before comparing controls.");
        };
        // The reply becomes the live patch on the worker's tick that read it; wait for that write.
        let until = Instant::now() + Duration::from_millis(200);
        while engine.live_patch() == before && Instant::now() < until {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let after = engine.live_patch();
        if engine.route_generation() != route {
            return changed();
        }
        let mut v = json!({
            "read": true,
            "ten_bit": ten_bit_readback(&image),
            "route_generation": route,
            "received_ms": reply.received_ms,
            "live_patch_name": after.metadata.name,
            "controls_changed": after.diff(&before).count(),
        });
        if let Some(why) = stopped_drone {
            v["stopped_drone"] = json!(why);
        }
        ok(v)
    }

    /// send_edit_buffer's description in full, served under the guide's Tool details.
    pub(crate) const SEND_EDIT_BUFFER_DETAILS: &str = "Write the live patch into the synth's edit buffer as one SysEx \
        dump, as the window's SEND does. The dump is the last edit buffer the synth sent with the live patch applied, so \
        its names, its unmapped bytes and every 10-bit value the live patch does not move stay as the synth had them; with \
        no edit buffer read yet it starts from a blank image. It overwrites whatever is in the edit buffer, knob moves \
        made on the synth included, so confirm must be true. The dump sent becomes the copy of the edit buffer kept here. \
        Stores nothing in a program slot (write_program_slot does). Refused when the synth is not connected or another \
        session has control.";

    #[tool(
        description = "Write the live patch into the synth's edit buffer as one SysEx dump, as the window's SEND does, \
            built on the last edit buffer the synth sent so its names and 10-bit values stay. Overwrites knob moves made \
            on the synth, so confirm must be true. Stores nothing in a program slot. Refused when the synth is not \
            connected or another session has control. Full rules: the guide's Tool details.",
        annotations(read_only_hint = false, destructive_hint = true, idempotent_hint = true, open_world_hint = false)
    )]
    async fn send_edit_buffer(&self, params: Parameters<SendEditBufferParams>) -> Result<CallToolResult, ErrorData> {
        self.mark("send_edit_buffer");
        if !params.0.confirm {
            return fail("confirm must be true to overwrite the synth's edit buffer. Nothing was sent");
        }
        let engine = self.engine().clone();
        if !engine.status().connection.is_connected() {
            return fail("the synth is not connected. Nothing was sent");
        }
        if let Err(e) = self.admit(Use::Edit) {
            return fail(e);
        }
        let built_on = engine.has_edit_buffer();
        if let Err(e) = engine.send_current_dump() {
            return fail(format!("the edit buffer was not sent: {e}. The synth's edit buffer is as it was"));
        }
        ok(json!({
            "sent": true,
            "live_patch_name": engine.live_patch().metadata.name,
            "built_on_edit_buffer": built_on,
        }))
    }

    /// set_speaker_saver's description in full, served under the guide's Tool details.
    pub(crate) const SET_SPEAKER_SAVER_DETAILS: &str = "Turn the speaker saver on or off. On, it caps the mixer volumes \
        at 100 (88 when all three panels are hot) whenever PEAK and RESONANCE are extreme, and turning it on clamps the \
        live patch at once, so a patch made louder while it was off does not play on. Any session may turn it on, at \
        any time and without control, since it only lowers volumes. Turning it off is refused to an assistant: the person \
        at the workstation window turns it off there, with two clicks on Speaker saver. Returns whether it is on and the \
        notices of any clamp.";

    #[tool(
        description = "Turn the speaker saver on or off. On, it caps mixer volumes when PEAK and RESONANCE are extreme \
            and clamps the live patch at once. Any session may turn it on, without control. Turning it off is refused \
            to an assistant: the person turns it off in the workstation window. Full rules: the guide's Tool details.",
        annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = true, open_world_hint = false)
    )]
    async fn set_speaker_saver(&self, params: Parameters<SetSpeakerSaverParams>) -> Result<CallToolResult, ErrorData> {
        self.mark("set_speaker_saver");
        let on = params.0.on;
        if !on && !self.principal().is_window() {
            tracing::warn!("set_speaker_saver: an agent asked to turn the speaker saver off; refused, the person turns it off in the window");
            return fail(
                "the speaker saver is turned off only by the person, in the workstation window (two clicks on Speaker \
                 saver). It stays as it was",
            );
        }
        let warnings = self.engine().write(|s| s.set_speaker_saver(on));
        ok(json!({ "speaker_saver": on, "warnings": warnings }))
    }

    /// compare_with_stored's description in full, served under the guide's Tool details.
    pub(crate) const COMPARE_WITH_STORED_DETAILS: &str = "The window and all sessions share one A/B comparison. \
        show \"stored\" puts the stored patch (the last one loaded, saved or written) in place of the live one, \
        keeping the live cords, through the speaker saver; show \"live\" brings the live patch back, keeping the cords as \
        they are then. Neither makes an undo step. When the patch changes some other way while the stored one shows (an \
        edit, a trajectory, a load, a knob on the synth), the compare ends and that change stays: the live patch from \
        before the compare goes onto the undo stack under \"Live patch from before A/B\" (ended_by_change). morph_xy is \
        refused while the stored patch shows. A MIDI route change also ends the compare. \
        show \"stored\" is refused while a mode or policy runs, since its next \
        write would end the compare. Refused when another session has control. A running \
        hold_beating_drone job stops first.";

    #[tool(
        description = "Share A/B with the window and all sessions. show \"stored\" puts the \
            stored patch in place of the live one, keeping the cords; show \"live\" brings the live patch back. No undo \
            step. A change made while the stored patch shows ends the compare and stays, with the earlier live patch one \
            undo back. Refused while a mode or policy runs or another session has control. Full rules: the guide's Tool details.",
        annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = true, open_world_hint = false)
    )]
    async fn compare_with_stored(&self, params: Parameters<CompareWithStoredParams>) -> Result<CallToolResult, ErrorData> {
        self.mark("compare_with_stored");
        let stored = match params.0.show.trim().to_ascii_lowercase().as_str() {
            "stored" => true,
            "live" => false,
            other => return fail(format!("show is \"{other}\"; use \"stored\" or \"live\". Nothing changed")),
        };
        // A stored patch already showing had to pass here, and a move since then ended the compare.
        if stored && let Err(e) = self.free_of_hands("the stored patch", [|s: &mut ps3300_core::state::SynthEngineState| drop(s.compare_stored())]) {
            return fail(e);
        }
        if let Err(e) = self.admit(Use::Edit) {
            return fail(e);
        }
        if stored && self.engine().read(|s| s.run_going()) {
            tracing::warn!("compare_with_stored refused: a policy runs");
            return fail(ps3300_core::run_mixer::NO_COMPARE_IN_RUN);
        }
        let stopped_drone = match self.yield_drone("compare_with_stored", &crate::beat_tools::every_pitch_field()).await {
            Ok(why) => why,
            Err(e) => return fail(e),
        };
        let engine = self.engine();
        let Some((changed, ended_by_change, warnings)) = engine.write(|s| {
            (!stored || !s.run_going()).then(|| s.show_stored(stored, engine.route_generation()))
        }) else { return fail(ps3300_core::run_mixer::NO_COMPARE_IN_RUN) };
        let mut v = json!({
            "showing": if stored { "stored" } else { "live" },
            "changed": changed,
            "ended_by_change": ended_by_change,
            "warnings": warnings,
        });
        if let Some(why) = stopped_drone {
            v["stopped_drone"] = json!(why);
        }
        ok(v)
    }

    /// morph_xy's description in full, served under the guide's Tool details.
    pub(crate) const MORPH_XY_DETAILS: &str = "Move the XY pad to (x, y), as a drag on the window's pad does: the live \
        sound becomes the bilinear mix of the four corners, x across from A to B (and C to D), y down from A and B to C \
        and D. Cords and the patch name stay. A corner with nothing captured holds the sound the morph started from, so \
        a pad with empty corners keeps the sound that plays: the live patch at the first move, kept while each move finds \
        the sound the last one left, and taken again once the sound changed some other way (a load, an edit). Each call \
        that changes the sound is one undo step. Refused while compare_with_stored shows the stored patch, and when \
        another session has control. A running hold_beating_drone job stops first. capture_corner fills a corner.";

    #[tool(
        description = "Move the XY pad to (x, y), each 0 to 1, as a drag on the window's pad does: the live sound \
            becomes the mix of the four corners (capture_corner fills one). An empty corner holds the sound the morph \
            started from, so empty corners keep the sound that plays. One undo step per call that changes the sound. \
            Refused while A/B shows the stored patch or another session has control. Full rules: the guide's Tool details.",
        annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = true, open_world_hint = false)
    )]
    pub(crate) async fn morph_xy(&self, params: Parameters<MorphXyParams>) -> Result<CallToolResult, ErrorData> {
        self.mark("morph_xy");
        let MorphXyParams { x, y } = params.0;
        if !(x.is_finite() && y.is_finite() && (0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y)) {
            return fail(format!("x {x} and y {y} must each be 0 to 1. Nothing changed"));
        }
        if let Err(e) = self.admit(Use::Edit) {
            return fail(e);
        }
        const STORED: &str = "A/B is showing the stored patch: compare_with_stored with show \"live\" first, then morph. Nothing changed";
        if self.engine().read(|s| s.showing_stored()) {
            return fail(STORED);
        }
        let stopped_drone = match self.yield_drone("morph_xy", &crate::beat_tools::every_pitch_field()).await {
            Ok(why) => why,
            Err(e) => return fail(e),
        };
        let label = self.undo_label("XY morph");
        let Some((changed, warnings, captured)) = self.edit(|s| {
            // A comparison may have started while the drone was stopping.
            if s.showing_stored() { return None }
            let (changed, warnings) = s.morph_step(Some(&label), x, y);
            Some((changed, warnings, s.corner_patches.each_ref().map(Option::is_some)))
        }) else { return fail(STORED) };
        let mut v = json!({
            "x": x,
            "y": y,
            "controls_changed": changed,
            "corners_captured": captured_corners(captured),
            "undo_label": (changed > 0).then_some(label),
            "warnings": warnings,
        });
        if let Some(why) = stopped_drone {
            v["stopped_drone"] = json!(why);
        }
        ok(v)
    }

    /// capture_corner's description in full, served under the guide's Tool details.
    pub(crate) const CAPTURE_CORNER_DETAILS: &str = "Keep the live sound in one corner of the XY pad, as the window's \
        Capture buttons do: A top left, B top right, C bottom left, D bottom right. morph_xy then mixes the four corners; \
        a corner never captured holds the sound the morph started from. The corners are shared with the window and last \
        until the app closes or the corner is captured again. Plays nothing and changes nothing on the synth, but it \
        changes what the next morph_xy plays, so it is refused when another session has control.";

    #[tool(
        description = "Keep the live sound in one corner of the XY pad (A top left, B top right, C bottom left, D bottom \
            right), as the window's Capture buttons do; morph_xy mixes the corners. Plays nothing and changes nothing on \
            the synth. Refused when another session has control. Full rules: the guide's Tool details.",
        annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = true, open_world_hint = false)
    )]
    async fn capture_corner(&self, params: Parameters<CaptureCornerParams>) -> Result<CallToolResult, ErrorData> {
        self.mark("capture_corner");
        let wanted = params.0.corner.trim().to_ascii_uppercase();
        let Some(i) = CORNERS.iter().position(|c| *c == wanted) else {
            return fail(format!("corner is \"{}\"; use A, B, C or D. Nothing was captured", params.0.corner));
        };
        if let Err(e) = self.admit(Use::Edit) {
            return fail(e);
        }
        let captured = self.engine().write(|s| {
            s.capture_corner(i);
            s.corner_patches.each_ref().map(Option::is_some)
        });
        ok(json!({
            "captured": CORNERS[i],
            "corners_captured": captured_corners(captured),
        }))
    }

    /// select_midi_port's description in full, served under the guide's Tool details.
    pub(crate) const SELECT_MIDI_PORT_DETAILS: &str = "Choose the MIDI port the synth is reached on, as the window's \
        port picker does: part of the port's name, matched without regard to case, or \"auto\" to let the workstation \
        find the synth's port itself. While ports are listed (available_ports), a name that matches none is refused \
        with nothing changed. The worker reconnects on its next scan, so the call returns before the new port is open: \
        read get_synth_status_and_patch for the connection. Refused when another session has control. A session \
        replay never repeats it, since the port belongs to the setup, not to the session.";

    #[tool(
        description = "Choose the MIDI port the synth is reached on, as the window's port picker does: part of the \
            port's name, or \"auto\". A name matching no listed port is refused. The worker reconnects on its next scan; \
            get_synth_status_and_patch shows the connection. Refused when another session has control. Full rules: the \
            guide's Tool details.",
        annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = true, open_world_hint = false)
    )]
    async fn select_midi_port(&self, params: Parameters<SelectMidiPortParams>) -> Result<CallToolResult, ErrorData> {
        self.mark("select_midi_port");
        let asked = params.0.port.trim().to_string();
        let wanted = (!asked.is_empty() && !asked.eq_ignore_ascii_case("auto")).then_some(asked);
        let engine = self.engine().clone();
        let listed = engine.status().available_ports;
        if let Some(w) = &wanted
            && !listed.is_empty()
            && !listed.iter().any(|name| ps3300_midi::ports::port_matches(name, Some(w)))
        {
            return fail(format!("no MIDI port's name holds \"{w}\"; the ports are {listed:?}. The port was not changed"));
        }
        if let Err(e) = self.admit(Use::Edit) {
            return fail(e);
        }
        if let Err(e) = engine.select_port(wanted.clone()) {
            return fail(format!("the port was not changed: {e}"));
        }
        ok(json!({
            "port": wanted.as_deref().unwrap_or("auto"),
            "available_ports": listed,
        }))
    }

    /// unplug_cord's description in full, served under the guide's Tool details.
    pub(crate) const UNPLUG_CORD_DETAILS: &str = "Remove one drawn cord by its id, as get_synth_status_and_patch \
        lists it under virtual_cables (e.g. \"cable-3\"). Every other cord stays, those on the same jack included; \
        apply_semantic_patch with clear_cables removes them all. One undo step, labelled \"Remove drawn cord\". \
        The unplugged field identifies the removed drawing. Report its endpoints from drawing_removed. Only a person \
        can unplug the physical cord. Refused if the ID is missing, the checklist changes or another session has control.";

    #[tool(
        description = "Erase one drawn cord by id (virtual_cables in get_synth_status_and_patch, e.g. \"cable-3\"). \
            Other drawings stay. One undo step. A person must unplug the physical cord. See the guide's Tool details.",
        annotations(read_only_hint = false, destructive_hint = true, idempotent_hint = false, open_world_hint = false)
    )]
    async fn unplug_cord(&self, params: Parameters<UnplugCordParams>) -> Result<CallToolResult, ErrorData> {
        self.mark("unplug_cord");
        let id = params.0.cord.trim().to_string();
        let engine = self.engine().clone();
        let (revision, drawn) = engine.read(|s| (s.cord_revision(), s.live_patch.virtual_cables.clone()));
        let Some(removed) = drawn.iter().find(|c| c.id == id) else {
            let ids = drawn.iter().map(|c| &c.id).collect::<Vec<_>>();
            tracing::warn!(%id, "unplug_cord refused an unknown drawing");
            return fail(format!("no cord has the id \"{id}\". Drawn cords: {ids:?}. Nothing changed."));
        };
        if let Err(e) = self.admit(Use::Edit) {
            return fail(e);
        }
        if !engine.write(|s| s.cord_revision() == revision && s.live_patch.virtual_cables == drawn && s.remove_cable(&id)) {
            tracing::warn!(%id, "unplug_cord refused a changed checklist");
            return fail("The wiring plan changed. Review the current jacks before removing a line.");
        }
        let left = drawn.iter().filter(|c| c.id != id).map(|c| &c.id).collect::<Vec<_>>();
        tracing::info!(%id, "removed a drawn cord");
        ok(json!({
            "unplugged": id, "cords": left,
            "drawing_removed": { "from": removed.from, "to": removed.to },
            "note": "Only the drawing changed. Unplug the physical cord separately."
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    const BEFORE_COMPARE: &str = "Live patch from before A/B";

    /// The JSON a tool returns, or its text as a string when it is not JSON.
    fn json_of(r: &CallToolResult) -> Value {
        let text = r.content.first().and_then(|c| c.as_text()).map(|t| t.text.clone()).unwrap_or_default();
        serde_json::from_str(&text).unwrap_or(Value::String(text))
    }
    use ps3300_core::cc::panel::{DLPF_CUTOFF, SG_FINE};
    use ps3300_core::hardware::CcTarget;
    use ps3300_core::preset::PresetLibrary;
    use ps3300_midi::{Engine, EngineConfig, FakeSynth, ProgramImage, fake_synth::filled_image, sysex};
    use serde_json::Value;

    fn is_error(r: &CallToolResult) -> bool {
        r.is_error == Some(true)
    }

    /// An image as one read from a synth, with LEFT's FINE between two 7-bit steps: a value only a
    /// dump carries, which a CC at its reading would round away.
    fn image_with_fine_between_steps(seed: u32, name: &str) -> (ProgramImage, u16) {
        let mut image = filled_image(seed, name);
        let x = sysex::cc_to_10bit(66) + 3;
        assert!(image.set_ten_bit(CcTarget::Panel(0), SG_FINE, x));
        (image, x)
    }

    /// A server on a fake synth whose edit buffer `image` has been read, so the engine's copy of
    /// the edit buffer holds `image`, 10-bit values included.
    async fn rig(image: &ProgramImage, tag: &str) -> (FakeSynth, Arc<Engine>, Ps3300McpServer) {
        let fake = FakeSynth::new();
        fake.set_edit_buffer(image.clone());
        let engine = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(fake.clone()), ..Default::default() });
        engine.write(|s| {
            s.limiter.speaker_saver = false;
            s.live_patch = image.patch();
        });
        engine.request_current_dump();
        wait_for(|| engine.image_on_synth().as_ref() == Some(image)).await;
        assert_eq!(engine.image_on_synth().as_ref(), Some(image), "the edit buffer was read");
        let server = Ps3300McpServer::new(None, engine.clone(), PresetLibrary::new(ps3300_core::test_dir::fresh(&format!("panel-{tag}"))));
        (fake, engine, server)
    }

    async fn wait_for(done: impl Fn() -> bool) {
        let until = Instant::now() + Duration::from_secs(3);
        while !done() && Instant::now() < until {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    fn args<T: serde::de::DeserializeOwned>(v: Value) -> Parameters<T> {
        Parameters(serde_json::from_value(v).unwrap())
    }

    /// program_change selects the slot through the engine, so the edit buffer kept here is the
    /// new program's once the synth sends it, not the old one with its 10-bit FINE. Seen failing
    /// with the engine call left out and the slot only noted on the live patch: the copy kept the
    /// first program. A raw program change cannot stand in for the engine call, since the engine
    /// refuses one on every other path.
    #[tokio::test]
    async fn program_change_reads_the_new_program_into_the_edit_buffer_kept() {
        let (first, _) = image_with_fine_between_steps(31, "First");
        let (fake, engine, s) = rig(&first, "program").await;
        let second = filled_image(32, "Second");
        // The synth loads the program into its edit buffer, which the fake does not model itself.
        fake.set_edit_buffer(second.clone());
        let r = s.program_change(args(json!({"slot": "B-02"}))).await.unwrap();
        assert!(!is_error(&r), "{}", json_of(&r));
        let v = json_of(&r);
        assert_eq!((v["program"].as_str(), v["edit_buffer_read"].as_bool()), (Some("B-02"), Some(true)), "{v}");
        wait_for(|| engine.image_on_synth().as_ref() == Some(&second)).await;
        assert_eq!(engine.image_on_synth().as_ref(), Some(&second), "the edit buffer kept is the new program's");
        assert!(engine.live_patch().same_sound(&second.patch()), "the live patch is the new program");
        assert!(engine.read(|st| s.change_desk().way_back(st)).is_some(), "the sound from before it can be gone back to");
        assert!(is_error(&s.program_change(args(json!({"slot": "Q-01"}))).await.unwrap()), "no such slot");
        engine.shutdown();
    }

    /// pull_edit_buffer asks the synth for its edit buffer and waits for it: a knob moved on the
    /// synth since the last read comes into the live patch and into the edit buffer kept here,
    /// 10-bit values included. Seen failing with the request left out: the call waited 2 s for a
    /// reply that never came and was refused.
    #[tokio::test]
    async fn pull_edit_buffer_brings_the_synth_s_knob_moves_into_the_edit_buffer_kept() {
        let (image, _) = image_with_fine_between_steps(41, "Pulled");
        let (fake, engine, s) = rig(&image, "pull").await;
        let mut moved = image.clone();
        let cutoff = moved.ten_bit(CcTarget::Panel(1), DLPF_CUTOFF).unwrap();
        assert!(moved.set_ten_bit(CcTarget::Panel(1), DLPF_CUTOFF, (cutoff + 300) % 1024));
        let (_, fine) = image_with_fine_between_steps(41, "Pulled");
        assert!(moved.set_ten_bit(CcTarget::Panel(0), SG_FINE, fine + 1));
        fake.set_edit_buffer(moved.clone());
        let r = s.pull_edit_buffer().await.unwrap();
        assert!(!is_error(&r), "{}", json_of(&r));
        assert_eq!(engine.image_on_synth().as_ref(), Some(&moved), "the edit buffer kept is the one the synth sent");
        assert!(engine.live_patch().same_sound(&moved.patch()), "the knob move is in the live patch");
        assert!(json_of(&r)["controls_changed"].as_u64().unwrap() >= 1, "{}", json_of(&r));
        engine.shutdown();
    }

    #[tokio::test]
    async fn pull_edit_buffer_reports_sub_cc_motion_from_the_fresh_reply() {
        use ps3300_core::cc::{mixer, panel};
        let (mut image, fine) = image_with_fine_between_steps(41, "Precision");
        let (fake, engine, s) = rig(&image, "precision").await;
        for (target, cc) in [(CcTarget::Panel(1), DLPF_CUTOFF), (CcTarget::Mixer, mixer::CH3_VOLUME)] {
            assert!(image.set_ten_bit(target, cc, fine - 1));
        }
        fake.set_edit_buffer(image.clone());
        let first = json_of(&s.pull_edit_buffer().await.unwrap());
        let k = SG_FINE.to_string();
        assert_eq!(first["ten_bit"]["panels"][0][&k], fine);
        assert_eq!(first["ten_bit"]["panels"][1][DLPF_CUTOFF.to_string()], fine - 1);
        assert_eq!(first["ten_bit"]["mixer"][mixer::CH3_VOLUME.to_string()], fine - 1);
        assert!(first["ten_bit"]["panels"][2].get(panel::SG_WAVEFORM.to_string()).is_none());
        assert!(first["ten_bit"]["mixer"].get(mixer::CH3_ON.to_string()).is_none());
        assert!(image.set_ten_bit(CcTarget::Panel(0), SG_FINE, fine - 1));
        fake.set_edit_buffer(image);
        let after = json_of(&s.pull_edit_buffer().await.unwrap());
        assert_eq!(after["controls_changed"], 0);
        assert_eq!(after["ten_bit"]["panels"][0][&k], fine - 1);
        assert_eq!(after["route_generation"], engine.route_generation());
        assert!(fake.program_writes().is_empty());
        engine.shutdown();
    }

    #[tokio::test]
    async fn pull_edit_buffer_refuses_to_certify_a_read_across_a_route_change() {
        let (image, _) = image_with_fine_between_steps(63, "Route");
        let (fake, engine, s) = rig(&image, "pull-route").await;
        fake.set_hold_replies(true);
        let route = engine.route_generation();
        let change = async {
            wait_for(|| fake.replies_held() > 0).await;
            assert!(fake.replies_held() > 0);
            engine.set_global_channel(4).unwrap();
            wait_for(|| engine.route_generation() != route).await;
            assert_ne!(engine.route_generation(), route);
            assert!(fake.release_reply(0));
        };
        let (reply, ()) = tokio::join!(s.pull_edit_buffer(), change);
        let r = reply.unwrap();
        assert!(is_error(&r) && json_of(&r).to_string().contains("route changed"), "{}", json_of(&r));
        engine.shutdown();
    }

    /// send_edit_buffer after an edit: the dump the synth gets is the edit buffer it sent with
    /// the edit applied, LEFT's FINE still between its 7-bit steps, and the copy kept here is
    /// that dump. Seen failing with the tool sending a dump built from the live patch alone
    /// (send_edit_buffer_dump of ProgramImage::from_patch): FINE landed on the 7-bit grid.
    #[tokio::test]
    async fn send_edit_buffer_keeps_the_10_bit_fine_and_the_edit_buffer_kept_follows() {
        let (image, fine) = image_with_fine_between_steps(51, "Sent");
        let (fake, engine, s) = rig(&image, "send").await;
        engine.write(|st| st.apply_semantic("brighter", &serde_json::from_value(json!({"panel_2": {"cutoff": 0.9}})).unwrap()));
        assert!(is_error(&s.send_edit_buffer(args(json!({"confirm": false}))).await.unwrap()), "confirm false sends nothing");
        assert_eq!(fake.edit_buffer().as_ref(), Some(&image), "nothing was sent");
        let r = s.send_edit_buffer(args(json!({"confirm": true}))).await.unwrap();
        assert!(!is_error(&r), "{}", json_of(&r));
        wait_for(|| fake.edit_buffer().as_ref() != Some(&image)).await;
        let on_synth = fake.edit_buffer().expect("the synth keeps the dump");
        assert_eq!(on_synth.ten_bit(CcTarget::Panel(0), SG_FINE), Some(fine), "LEFT's FINE kept its 10 bits");
        assert!(on_synth.patch().same_sound(&engine.live_patch()), "the dump carries the edit");
        wait_for(|| engine.image_on_synth().as_ref() == Some(&on_synth)).await;
        assert_eq!(engine.image_on_synth().as_ref(), Some(&on_synth), "the edit buffer kept is the dump sent");
        engine.shutdown();
    }

    /// An agent may turn the speaker saver on but not off; the window's session may do both.
    /// Seen failing with the principal check left out: the agent's off went through.
    #[tokio::test]
    async fn an_agent_cannot_turn_the_speaker_saver_off_and_the_window_can() {
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        let s = Ps3300McpServer::new(None, engine.clone(), PresetLibrary::new(std::env::temp_dir().join("ps3300-panel-saver")));
        engine.write(|st| st.limiter.speaker_saver = true);
        let r = s.set_speaker_saver(args(json!({"on": false}))).await.unwrap();
        assert!(is_error(&r) && json_of(&r).as_str().is_some_and(|t| t.contains("workstation window")), "{}", json_of(&r));
        assert!(engine.read(|st| st.limiter.speaker_saver), "the saver stays on");
        let window = s.window_session();
        assert!(!is_error(&window.set_speaker_saver(args(json!({"on": false}))).await.unwrap()));
        assert!(!engine.read(|st| st.limiter.speaker_saver), "the window turned it off");
        assert!(!is_error(&s.set_speaker_saver(args(json!({"on": true}))).await.unwrap()), "an agent turns it on");
        assert!(engine.read(|st| st.limiter.speaker_saver));
        engine.shutdown();
    }

    /// unplug_cord removes the one cord named and keeps the others, one on the same jack
    /// included. Seen failing with the window's unplug at a jack in its place (every cord on the
    /// cord's source jack removed): the second cord from MG1 went too.
    #[tokio::test]
    async fn unplug_cord_removes_one_cord_and_keeps_the_others() {
        use ps3300_core::cables::VirtualCable;
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        let s = Ps3300McpServer::new(None, engine.clone(), PresetLibrary::new(std::env::temp_dir().join("ps3300-panel-unplug")));
        let cords: Vec<VirtualCable> = serde_json::from_value(json!([
            {"id": "one", "from": {"mg1_out": 1}, "to": {"ext_freq_control": 2}},
            {"id": "two", "from": {"mg1_out": 1}, "to": {"ext_cutoff_control": 3}},
            {"id": "three", "from": {"mg2_out": 2}, "to": {"ext_peak_freq_control": 1}}
        ]))
        .unwrap();
        engine.write(|st| st.add_cables(cords, true)).unwrap();
        let r = s.unplug_cord(args(json!({"cord": "one"}))).await.unwrap();
        assert!(!is_error(&r), "{}", json_of(&r));
        assert_eq!(json_of(&r)["unplugged"], "one");
        assert!(json_of(&r)["note"].as_str().is_some_and(|t| t.contains("physical cord")));
        assert_eq!(json_of(&r)["drawing_removed"]["to"], json!({"ext_freq_control":2}));
        let left: Vec<String> = engine.read(|st| st.live_patch.virtual_cables.iter().map(|c| c.id.clone()).collect());
        assert_eq!(left, ["two", "three"]);
        let r = s.unplug_cord(args(json!({"cord": "nine"}))).await.unwrap();
        assert!(is_error(&r) && json_of(&r).as_str().is_some_and(|t| t.contains("\"two\"")), "the ids are listed: {}", json_of(&r));
        assert_eq!(engine.read(|st| st.live_patch.virtual_cables.len()), 2, "nothing was unplugged");
        engine.write(|st| st.undo());
        assert_eq!(engine.read(|st| st.live_patch.virtual_cables.len()), 3, "one undo brings the cord back");
        engine.shutdown();
    }

    /// morph_xy with empty corners right after a load keeps the sound the load set, and a corner
    /// captured then pulls the sound toward it; capture_corner changes nothing on the synth.
    #[tokio::test]
    async fn morph_xy_keeps_the_live_sound_with_empty_corners_and_follows_a_captured_one() {
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        let s = Ps3300McpServer::new(None, engine.clone(), PresetLibrary::new(std::env::temp_dir().join("ps3300-panel-morph")));
        engine.write(|st| st.load_patch("Load preset: pad", filled_image(61, "Pad").patch()));
        let loaded = engine.live_patch();
        let r = s.morph_xy(args(json!({"x": 0.3, "y": 0.7}))).await.unwrap();
        assert!(!is_error(&r), "{}", json_of(&r));
        assert_eq!(json_of(&r)["controls_changed"], 0, "{}", json_of(&r));
        assert!(engine.live_patch().same_sound(&loaded), "the first move after a load keeps its sound");
        engine.write(|st| st.apply_semantic("dark", &serde_json::from_value(json!({"all_panels": {"cutoff": 0.0}})).unwrap()));
        let dark = engine.live_patch();
        assert!(!is_error(&s.capture_corner(args(json!({"corner": "d"}))).await.unwrap()));
        assert!(engine.live_patch().same_sound(&dark), "capturing changes nothing");
        engine.write(|st| st.apply_semantic("bright", &serde_json::from_value(json!({"all_panels": {"cutoff": 1.0}})).unwrap()));
        let r = s.morph_xy(args(json!({"x": 1.0, "y": 1.0}))).await.unwrap();
        assert!(json_of(&r)["controls_changed"].as_u64().unwrap() > 0, "{}", json_of(&r));
        assert!(engine.live_patch().same_sound(&dark), "corner D is the captured sound");
        assert!(is_error(&s.morph_xy(args(json!({"x": 1.5, "y": 0.0}))).await.unwrap()), "x past the pad");
        engine.shutdown();
    }

    fn compare_server() -> Ps3300McpServer {
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        engine.write(|s| s.edit("draft", |p| {
            p.metadata.name = "Draft".into();
            p.set(CcTarget::Panel(0), DLPF_CUTOFF, 31);
        }));
        Ps3300McpServer::new(None, engine, PresetLibrary::new(ps3300_core::test_dir::fresh("compare")))
    }

    #[tokio::test]
    async fn stored_compare_status_tracks_preview_and_xy_without_making_an_edit() {
        let s = compare_server();
        let engine = s.engine();
        for corner in ["d", "a"] {
            assert!(!is_error(&s.capture_corner(args(json!({"corner": corner}))).await.unwrap()));
        }
        s.morph_xy(args(json!({"x": 0.25, "y": 0.75}))).await.unwrap();
        let live = engine.live_patch();
        let status = || crate::server::status_json(engine, false);
        let v = status();
        assert_eq!(v["xy"]["corners_captured"], json!(["A", "D"]));
        assert_eq!(v["xy"]["position"], json!([0.25, 0.75]));
        assert_eq!(v["compare"]["showing"], "live");
        let before = engine.read(|st| st.history.revision());
        for _ in 0..2 {
            let r = s.compare_with_stored(args(json!({"show": "stored"}))).await.unwrap();
            assert!(!is_error(&r), "{}", json_of(&r));
            let v = status();
            assert_eq!(v["compare"]["showing"], "stored");
            assert_eq!(v["patch_name"], "Init");
            assert_eq!(v["xy"], json!({"corners_captured": ["A", "D"], "position": null}));
        }
        assert!(!is_error(&s.compare_with_stored(args(json!({"show": "live"}))).await.unwrap()));
        assert_eq!(engine.live_patch(), live);
        assert_eq!(engine.read(|st| st.history.revision()), before);
        engine.shutdown();
    }

    #[tokio::test]
    async fn stored_compare_edit_puts_the_original_live_patch_one_undo_back_immediately() {
        let s = compare_server();
        let engine = s.engine();
        let original = engine.live_patch();
        let before = engine.read(|st| st.history.revision());
        assert!(!is_error(&s.compare_with_stored(args(json!({"show": "stored"}))).await.unwrap()));
        let edit = |dry| json!({"patch_name": "Changed", "patch": {"panel_1": {"cutoff": 0.9}}, "dry_run": dry});
        assert!(!is_error(&s.call_edit_tool("apply_semantic_patch", edit(true)).await.unwrap()));
        assert!(is_error(&s.new_session().call_edit_tool("apply_semantic_patch", edit(false)).await.unwrap()));
        assert_eq!(engine.read(|st| st.history.revision()), before);
        assert!(!is_error(&s.call_edit_tool("apply_semantic_patch", edit(false)).await.unwrap()));
        let changed = engine.live_patch();
        assert_eq!(changed.metadata.name, "Changed");
        // No subsequent compare, morph or even a status call may be needed for this.
        assert_eq!(engine.write(|st| st.undo()).as_deref(), Some(BEFORE_COMPARE));
        assert_eq!(engine.live_patch(), original);
        assert_eq!(engine.read(|st| st.history.recent_labels(2)), ["draft"], "no temporary preview in history");
        assert!(engine.write(|st| st.redo()).is_some());
        assert_eq!(engine.live_patch(), changed);
        let v = crate::server::status_json(engine, false);
        assert_eq!(v["compare"]["showing"], "live");
        let r = json_of(&s.compare_with_stored(args(json!({"show": "live"}))).await.unwrap());
        assert_eq!(r["ended_by_change"], true);
        assert_eq!(engine.live_patch(), changed);
        engine.shutdown();
    }

    #[tokio::test]
    async fn stored_compare_control_change_survives_return_to_the_same_value() {
        let s = compare_server();
        let engine = s.engine();
        let original = engine.live_patch();
        assert!(!is_error(&s.compare_with_stored(args(json!({"show": "stored"}))).await.unwrap()));
        let shown = engine.live_patch();
        let cutoff = shown.get(CcTarget::Panel(0), DLPF_CUTOFF);
        for value in [cutoff ^ 16, cutoff] {
            engine.write(|st| st.set_cc_live(CcTarget::Panel(0), DLPF_CUTOFF, value));
        }
        let v = json_of(&s.compare_with_stored(args(json!({"show": "live"}))).await.unwrap());
        assert_eq!(v["ended_by_change"], true);
        assert_eq!(engine.live_patch(), shown);
        assert_eq!(engine.write(|st| st.undo()).as_deref(), Some(BEFORE_COMPARE));
        assert_eq!(engine.live_patch(), original);
        engine.shutdown();
    }

    #[tokio::test]
    async fn stored_compare_keeps_existing_redo_and_undo_targets() {
        let s = compare_server();
        let engine = s.engine();
        let original = engine.live_patch();
        engine.write(|st| st.edit("next", |p| p.metadata.name = "Next".into()));
        let next = engine.live_patch();
        engine.write(|st| st.undo()).unwrap();
        let revision = engine.read(|st| st.history.revision());
        for show in ["stored", "live", "stored"] {
            assert!(!is_error(&s.compare_with_stored(args(json!({"show": show}))).await.unwrap()));
        }
        assert_eq!(engine.read(|st| st.history.revision()), revision);
        assert_eq!(engine.write(|st| st.redo()).as_deref(), Some("next"));
        assert_eq!(engine.live_patch(), next);
        assert_eq!(engine.write(|st| st.undo()).as_deref(), Some("next"));
        assert_eq!(engine.live_patch(), original);
        engine.shutdown();
    }

    #[tokio::test]
    async fn stored_compare_does_not_restore_across_a_midi_route_change() {
        let s = compare_server();
        let engine = s.engine();
        let original = engine.live_patch();
        assert!(!is_error(&s.compare_with_stored(args(json!({"show": "stored"}))).await.unwrap()));
        let shown = engine.live_patch();
        let route = engine.route_generation();
        engine.set_global_channel(3).unwrap();
        wait_for(|| engine.route_generation() != route).await;
        assert_ne!(engine.route_generation(), route);
        let v = json_of(&s.compare_with_stored(args(json!({"show": "live"}))).await.unwrap());
        assert_eq!((v["changed"].as_bool(), v["ended_by_change"].as_bool()), (Some(false), Some(true)));
        assert_eq!(engine.live_patch(), shown);
        assert_eq!(engine.write(|st| st.undo()).as_deref(), Some(BEFORE_COMPARE));
        assert_eq!(engine.live_patch(), original);
        engine.shutdown();
    }

    #[tokio::test]
    async fn stored_compare_started_in_the_window_can_be_finished_by_an_agent() {
        let s = compare_server();
        let engine = s.engine();
        let original = engine.live_patch();
        assert!(engine.write(|st| st.show_stored(true, engine.route_generation())).0);
        assert!(is_error(&s.morph_xy(args(json!({"x": 0.5, "y": 0.5}))).await.unwrap()));
        let v = json_of(&s.compare_with_stored(args(json!({"show": "stored"}))).await.unwrap());
        assert_eq!(v["changed"], false);
        let v = json_of(&s.compare_with_stored(args(json!({"show": "live"}))).await.unwrap());
        assert_eq!(v["changed"], true);
        assert!(!engine.read(|st| st.showing_stored()));
        assert_eq!(engine.live_patch(), original);
        assert_eq!(engine.read(|st| st.history.recent_labels(2)), ["draft"]);
        engine.shutdown();
    }

    /// compare_with_stored shows the stored patch and brings the live one back; a change made
    /// while the stored patch shows ends the compare and stays, with the earlier live patch one
    /// undo back, and morph_xy waits for the compare to end.
    #[tokio::test]
    async fn compare_with_stored_shows_and_restores_and_a_change_ends_it() {
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        let s = Ps3300McpServer::new(None, engine.clone(), PresetLibrary::new(std::env::temp_dir().join("ps3300-panel-compare")));
        engine.write(|st| {
            st.load_patch("Load preset: stored", filled_image(71, "Stored").patch());
            st.limiter.speaker_saver = false;
        });
        let stored = engine.live_patch();
        engine.write(|st| st.apply_semantic("edited", &serde_json::from_value(json!({"all_panels": {"cutoff": 0.1}})).unwrap()));
        let live = engine.live_patch();
        let v = json_of(&s.compare_with_stored(args(json!({"show": "stored"}))).await.unwrap());
        assert_eq!((v["showing"].as_str(), v["changed"].as_bool()), (Some("stored"), Some(true)), "{v}");
        assert!(engine.live_patch().same_sound(&stored));
        assert!(is_error(&s.morph_xy(args(json!({"x": 0.5, "y": 0.5}))).await.unwrap()), "no morph while A/B shows stored");
        let v = json_of(&s.compare_with_stored(args(json!({"show": "live"}))).await.unwrap());
        assert_eq!(v["showing"], "live", "{v}");
        assert!(engine.live_patch().same_sound(&live), "the live patch is back");
        s.compare_with_stored(args::<CompareWithStoredParams>(json!({"show": "stored"}))).await.unwrap();
        engine.write(|st| st.apply_semantic("meanwhile", &serde_json::from_value(json!({"all_panels": {"cutoff": 0.6}})).unwrap()));
        let meanwhile = engine.live_patch();
        let v = json_of(&s.compare_with_stored(args(json!({"show": "live"}))).await.unwrap());
        assert_eq!((v["ended_by_change"].as_bool(), v["changed"].as_bool()), (Some(true), Some(false)), "{v}");
        assert!(engine.live_patch().same_sound(&meanwhile), "the change stays");
        assert_eq!(engine.read(|st| st.history.recent_labels(1)), [BEFORE_COMPARE]);
        let run = engine.arm_restore();
        let r = s.compare_with_stored(args(json!({"show": "stored"}))).await.unwrap();
        assert!(is_error(&r), "no compare while a policy runs: {}", json_of(&r));
        assert!(engine.live_patch().same_sound(&meanwhile));
        engine.finish_restore(run);
        engine.shutdown();
    }

    /// Every panel tool checks control before it changes anything: a session without control,
    /// or an agent kept out while the window runs a job, must not stop another session's drone
    /// or end its A/B before it is refused. Seen failing with program_change, pull_edit_buffer,
    /// compare_with_stored and morph_xy asking the drone to stop, and morph_xy settling the
    /// compare, before admit.
    #[test]
    fn every_panel_tool_admits_before_it_stops_a_drone_or_ends_a_compare() {
        let code = include_str!("panel_tools.rs").split_once("\n#[cfg(test)]").map_or("", |(c, _)| c);
        for tool in ["program_change", "pull_edit_buffer", "compare_with_stored", "morph_xy", "capture_corner"] {
            let body = code.split(&format!("async fn {tool}(")).nth(1).and_then(|b| b.split("\n    }\n").next()).expect(tool);
            let admit = body.find("self.admit(").unwrap_or_else(|| panic!("{tool} never admits"));
            for later in ["yield_drone(", "settle(", ".write("] {
                if let Some(at) = body.find(later) {
                    assert!(admit < at, "{tool} calls {later} before admit");
                }
            }
        }
    }

    /// A session without control cannot change the XY corners the holder's next morph plays.
    /// Seen failing with capture_corner passing no admit: the other session's capture went
    /// through.
    #[tokio::test]
    async fn capture_corner_is_refused_to_a_session_without_control() {
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        let s = Ps3300McpServer::new(None, engine.clone(), PresetLibrary::new(std::env::temp_dir().join("ps3300-panel-corner")));
        let other = s.new_session();
        assert!(!is_error(&s.capture_corner(args(json!({"corner": "a"}))).await.unwrap()), "s takes control");
        let r = other.capture_corner(args(json!({"corner": "b"}))).await.unwrap();
        assert!(is_error(&r), "{}", json_of(&r));
        assert_eq!(engine.read(|st| st.corner_patches.each_ref().map(Option::is_some)), [true, false, false, false], "corner B stays empty");
        engine.shutdown();
    }
}
