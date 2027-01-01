//! rate_sound and query_atlas: taste memory. rate_sound keeps what the person at the synth
//! thought of the live patch (a rating 1 to 5, free tags, a note) as one line of an atlas, with
//! the patch read through this unit's measured curves, the unit's identity and the age of the
//! tuning calibration in use. query_atlas reads ratings back, filtered by tags, rating and
//! physical ranges. Both sit on their own router (`atlas_router`), joined to the main one in
//! `server.rs`.
//!
//! Neither plays nor changes the synth, so neither passes `admit`: another session's lease does
//! not stop a rating. rate_sound writes only under `<data dir>/ps3300/atlas`, through
//! `ps3300_core::atlas::AtlasStore`, and adds a line without changing any other.

use ps3300_core::atlas::{self, AtlasEntry, AtlasStore, PhysicalRange, Query, Rating};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::schemars::{self, JsonSchema};
use rmcp::{ErrorData, tool, tool_router};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::server::{Ps3300McpServer, fail, ok};

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RateSoundParams {
    /// How much you like the sound playing now, 1 (no) to 5 (keep this).
    pub rating: i64,
    /// Free tags, e.g. ["pad", "warm", "talkbox"]. Stored lower case and trimmed, duplicates dropped; at most 16,
    /// each at most 40 characters.
    #[serde(default)]
    pub tags: Vec<String>,
    /// A note in your own words, at most 500 characters.
    #[serde(default)]
    pub note: Option<String>,
    /// The atlas file: a bare name ending in .jsonl, kept under atlas/ in the app data directory. Default
    /// atlas.jsonl.
    #[serde(default)]
    pub atlas: Option<String>,
    /// Minutes since the synth was powered on, when known, 0 to 100000: the synth drifts as it warms up, so the
    /// same knobs can sound different an hour later. Kept on the rating's line.
    #[serde(default)]
    pub minutes_since_power_on: Option<f64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct QueryAtlasParams {
    /// Nearest successful measured takes. A distance of zero matches exactly.
    /// Equal weights for octaves, doublings of duration plus 10 ms, and 6 dB.
    #[serde(default)]
    pub sound_target: Option<ps3300_core::sound_match::SoundTarget>,
    /// The atlas file to read: a bare name ending in .jsonl. Default atlas.jsonl.
    #[serde(default)]
    pub atlas: Option<String>,
    /// Keep ratings that carry every one of these tags.
    #[serde(default)]
    pub tags: Vec<String>,
    /// Keep ratings that carry at least one of these tags.
    #[serde(default)]
    pub any_tags: Vec<String>,
    /// Lowest rating kept, 1 to 5. Points explore_region measured carry rating 0 and the tag explored, so any
    /// min_rating leaves them out and tags ["explored"] keeps them alone.
    #[serde(default)]
    pub min_rating: Option<u8>,
    /// Highest rating kept, 1 to 5.
    #[serde(default)]
    pub max_rating: Option<u8>,
    /// Physical ranges every kept rating must meet, e.g. [{"field": "cutoff_hz", "min": 500, "max": 2000}]. The
    /// values are the knobs read through this unit's measured curves when the sound was rated.
    #[serde(default)]
    pub ranges: Vec<PhysicalRange>,
    /// Only ratings made on the synth connected now (its Device Inquiry identity). Refused before the synth
    /// has answered.
    #[serde(default)]
    pub this_unit_only: bool,
    /// Most ratings returned, 1 to 100. Default 10. Best rated first, newest first among equals.
    #[serde(default)]
    pub limit: Option<usize>,
    /// Include each rating's full patch as knobs (apply_semantic_patch takes it back). Default true.
    #[serde(default)]
    pub include_knobs: Option<bool>,
}

/// The atlas's lines counted as the taste resource and query_atlas both report them:
/// `ratings_in_atlas`, the person's ratings (1 to 5), and `explored_points`, the points
/// explore_region measured (rating 0).
pub(crate) fn line_counts(entries: &[AtlasEntry]) -> (usize, usize) {
    let explored = entries.iter().filter(|e| e.rating == 0).count();
    (entries.len() - explored, explored)
}

/// One kept rating as query_atlas returns it.
pub(crate) fn entry_json(e: &AtlasEntry, knobs: bool) -> Value {
    let mut v = json!({
        "id": e.id,
        "rating": e.rating,
        "tags": e.tags,
        "patch_name": e.patch_name,
        "rated_at_unix_s": e.rated_at_unix_s,
        "unit": e.unit.as_ref().map(|u| u.key.clone()),
        "latest_calibration_age_s": e.latest_calibration_age_s,
        "panels": e.panels,
    });
    if let Some(n) = &e.note {
        v["note"] = json!(n);
    }
    if let Some(x) = &e.explored {
        v["explored"] = json!(x);
    }
    if knobs {
        // In apply_semantic_patch's shape; the stored SemanticPatch's {"panels": [...]} would be
        // read there as a mixer change alone.
        v["knobs"] = crate::session_tools::full_partial(&e.knobs);
    }
    v
}

#[tool_router(router = atlas_router, vis = "pub(crate)")]
impl Ps3300McpServer {
    /// rate_sound's description in full, served under the guide's Tool details.
    pub(crate) const RATE_SOUND_DETAILS: &str = "Rate the sound playing now, 1 to 5, with free tags and a note, into the atlas (taste memory). \
            Stores the live patch as knobs and, per panel, read through this unit's measured curves in physical units \
            (cutoff_hz, reso_1_hz to reso_3_hz, em_attack_ms, em_decay_ms, em_release_ms, mg1_rate_hz, mg2_rate_hz, \
            sg_mod_mg1_cents; cutoff_hz on A3, key 57, as cutoff_key says, since a rating names no key), with whether \
            the panel sounds, its waveform and footage, the synth's Device Inquiry \
            identity and the age of each panel's tuning calibration. Physical units, because one knob value is a \
            different sound on another panel: steps 1 and 2 of SG MG1 INTENSITY give +/-4 and +/-28 cents on LEFT, 0 and \
            3 on CENTER. query_atlas reads ratings back. Plays nothing and changes nothing on the synth; adds one line \
            to a .jsonl under atlas/ in the app data directory.";

    #[tool(
        description = "Rate the sound playing now, 1 to 5, with free tags and a note, into the atlas (taste memory). Stores the \
            live patch as knobs and, per panel, in physical units through this unit's measured curves, with whether the panel \
            sounds, its waveform and footage, the synth's identity and each panel's calibration age: one knob value is a \
            different sound on another panel. query_atlas reads ratings back. Plays nothing and changes nothing on the synth; \
            adds one line to a .jsonl under atlas/ in the app data directory. Full rules: the guide's Tool details.",
        annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = false)
    )]
    async fn rate_sound(&self, params: Parameters<RateSoundParams>) -> Result<CallToolResult, ErrorData> {
        self.mark("rate_sound");
        match self.rate(params.0).await {
            Ok(v) => ok(v),
            Err(e) => fail(e),
        }
    }

    #[tool(
        description = "Find measured sounds by sound_target or filter atlas entries by tags, rating \
            range, physical ranges (e.g. cutoff_hz 500 to 2000 on any sounding panel, or on panel 2) and the unit \
            connected now. Returns nearest sound matches or best ratings first, each with its tags, note, per-panel physical summary \
            and, unless include_knobs is false, the patch as knobs for apply_semantic_patch, and the atlas's counts as \
            ps3300://memory/taste gives them: ratings_in_atlas (ratings 1 to 5) and explored_points (explore_region's \
            rating 0 points). Reads only.",
        annotations(read_only_hint = true, destructive_hint = false, idempotent_hint = true, open_world_hint = false)
    )]
    async fn query_atlas(&self, params: Parameters<QueryAtlasParams>) -> Result<CallToolResult, ErrorData> {
        self.mark("query_atlas");
        match self.query(params.0).await {
            Ok(v) => ok(v),
            Err(e) => fail(e),
        }
    }
}

/// Run `f` on the atlas off the async runtime's threads: every read and every added line goes
/// through the whole file, which grows with each one.
pub(crate) async fn on_atlas<T: Send + 'static>(
    server: &Ps3300McpServer,
    f: impl FnOnce(&AtlasStore) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let store = server.atlas().clone();
    crate::jobs::blocking(move || f(&store)).await.map_err(|e| format!("the atlas was not read or written: {e}"))?
}

impl Ps3300McpServer {
    async fn rate(&self, p: RateSoundParams) -> Result<Value, String> {
        let (knobs, patch_name) = self.engine().read(|s| (s.semantic(), s.assistant_banner.patch_name.clone()));
        let ages = self.corrections().map(|c| c.map(|c| c.age_s));
        let minutes_on = atlas::minutes_on(p.minutes_since_power_on).map_err(|e| format!("{e}. Nothing was written."))?;
        let rating = Rating { rating: p.rating, tags: p.tags, note: p.note };
        let mut entry = AtlasEntry::new(&rating, &patch_name, knobs, self.unit(), ages, ps3300_core::profile::now_unix_s())
            .map_err(|e| format!("{e}. Nothing was written."))?;
        entry.minutes_since_power_on = minutes_on;
        let now_ms = crate::clock::unix_ms();
        let (entry, path, lines) = on_atlas(self, move |atlas| {
            let (path, lines) = atlas.append(p.atlas.as_deref(), &mut entry, now_ms).map_err(|e| format!("{e}. Nothing was written."))?;
            Ok((entry, path, lines))
        })
        .await?;
        let mut v = json!({
            "saved": true,
            "path": path.display().to_string(),
            "lines": lines,
            "id": entry.id,
            "rating": entry.rating,
            "tags": entry.tags,
            "patch_name": entry.patch_name,
            "unit": entry.unit.as_ref().map(|u| u.key.clone()),
            "calibration_age_s": entry.calibration_age_s,
            "latest_calibration_age_s": entry.latest_calibration_age_s,
            "panels": entry.panels,
        });
        if let Some(m) = entry.minutes_since_power_on {
            v["minutes_since_power_on"] = json!(m);
        }
        if entry.unit.is_none() {
            v["unit_note"] = json!("the synth has not answered the Device Inquiry, so this rating names no unit");
        }
        Ok(v)
    }

    async fn query(&self, p: QueryAtlasParams) -> Result<Value, String> {
        let unit_key = if p.this_unit_only {
            Some(self.unit().map(|u| u.key).ok_or("this_unit_only: the synth has not answered the Device Inquiry, so the unit is unknown")?)
        } else {
            None
        };
        let mut q = Query {
            tags: p.tags,
            any_tags: p.any_tags,
            min_rating: p.min_rating,
            max_rating: p.max_rating,
            ranges: p.ranges,
            unit_key,
            limit: p.limit.unwrap_or(atlas::DEFAULT_RESULTS),
        };
        q.check()?;
        if let Some(target) = p.sound_target { target.check()?; }
        on_atlas(self, move |atlas| {
            let read = atlas.read(p.atlas.as_deref())?;
            let knobs = p.include_knobs.unwrap_or(true);
            let (results, matched): (Vec<Value>, usize) = if let Some(target) = p.sound_target {
                let (kept, total) = target.rank(read.entries.iter().filter(|e| q.keeps(e)), q.limit);
                (kept.into_iter().map(|(e, distance)| {
                    let mut v = entry_json(e, knobs);
                    v["distance"] = json!(distance);
                    v
                }).collect(), total)
            } else {
                let (kept, total) = q.run(&read.entries);
                (kept.into_iter().map(|e| entry_json(e, knobs)).collect(), total)
            };
            let (ratings, explored) = line_counts(&read.entries);
            let mut v = json!({
                "path": read.path.display().to_string(),
                "ratings_in_atlas": ratings,
                "explored_points": explored,
                "matched": matched,
                "returned": results.len(),
                "results": results,
            });
            if read.unreadable_lines > 0 {
                v["unreadable_lines"] = json!(read.unreadable_lines);
            }
            let incompatible = read.incompatible_brightness();
            if incompatible > 0 {
                v["brightness_notice"] = json!(format!(
                    "{incompatible} explored points use another brightness scale. Measure those patches again to rank by power-weighted centroid."
                ));
            }
            if let Some(target) = p.sound_target {
                v["sound_target"] = json!(target);
                v["note"] = json!("Only successful takes with all requested measurements. Smaller distances are closer.");
            } else if ratings == 0 {
                v["note"] = json!("no ratings in this atlas yet: rate_sound adds one");
            }
            Ok(v)
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ps3300_core::preset::PresetLibrary;
    use ps3300_core::scala::TuningCorrection;
    use ps3300_midi::{Engine, EngineConfig};
    use std::path::PathBuf;

    fn args<T: serde::de::DeserializeOwned>(v: Value) -> Parameters<T> {
        Parameters(serde_json::from_value(v).unwrap())
    }

    fn body(r: &CallToolResult) -> (bool, Value) {
        let text = serde_json::to_value(r).unwrap()["content"][0]["text"].as_str().unwrap_or_default().to_string();
        (r.is_error == Some(true), serde_json::from_str(&text).unwrap_or(Value::String(text)))
    }

    fn server(tag: &str) -> (Ps3300McpServer, PathBuf) {
        let dir = ps3300_core::test_dir::fresh(&format!("atlas-tools-{tag}"));
        let engine = Engine::start(EngineConfig { midi_enabled: false, ..Default::default() });
        let s = Ps3300McpServer::new(Some(&dir), engine, PresetLibrary::new(dir.join("presets")));
        (s, dir)
    }

    /// Set every panel's cutoff and the patch name, as a load would.
    fn set_sound(s: &Ps3300McpServer, name: &str, cutoff: f32) {
        s.engine().write(|st| {
            let mut k = st.semantic();
            for p in &mut k.panels {
                p.cutoff = cutoff;
            }
            st.set_sound_live(&k);
            st.assistant_banner.patch_name = name.to_string();
        });
    }

    #[tokio::test]
    async fn a_rating_stores_the_live_patch_in_physical_units_and_reads_back() {
        let (s, dir) = server("rate");
        set_sound(&s, "Warm Pad", 0.3);
        let center = TuningCorrection { fine_cents: 4.0, pot_cents: [0.0; 12], ..Default::default() };
        s.engine().record_session_tuning([None, Some(center), None], std::time::Instant::now(), None);
        let (err, v) = body(&s.rate_sound(args(json!({"rating": 4, "tags": ["Pad", "warm"], "note": "for the intro"}))).await.unwrap());
        assert!(!err, "{v:#}");
        assert_eq!((v["lines"].as_u64(), v["tags"].clone()), (Some(1), json!(["pad", "warm"])));
        // The live patch holds 0.3 as CC 38 (0.299), which LEFT's measured curve reads as 1076 Hz.
        assert_eq!(s.engine().read(|st| st.live_patch.get(ps3300_core::hardware::CcTarget::Panel(0), ps3300_core::cc::panel::DLPF_CUTOFF)), 38);
        assert_eq!(v["panels"][0]["physical"]["cutoff_hz"], 1076.0, "the stored summary is the live knob through LEFT's curve");
        assert_eq!(v["calibration_age_s"][1], 0, "CENTER's calibration was made just now");
        assert!(v["calibration_age_s"][0].is_null() && v["latest_calibration_age_s"] == 0, "{v:#}");
        assert!(v["unit"].is_null() && v["unit_note"].as_str().unwrap().contains("Device Inquiry"), "offline: no unit");

        set_sound(&s, "Bright Lead", 0.6);
        let (err, v) = body(&s.rate_sound(args(json!({"rating": 2, "tags": ["lead"]}))).await.unwrap());
        assert!(!err && v["lines"] == 2, "{v:#}");

        let q = |a: Value| {
            let s = s.clone();
            async move { body(&s.query_atlas(args(a)).await.unwrap()) }
        };
        let (_, all) = q(json!({})).await;
        assert_eq!((all["ratings_in_atlas"].as_u64(), all["matched"].as_u64()), (Some(2), Some(2)));
        assert_eq!(all["results"][0]["patch_name"], "Warm Pad", "best rated first");
        assert_eq!(all["results"][0]["note"], "for the intro");
        assert!(all["results"][0]["knobs"]["panel_1"].is_object(), "the patch comes back as knobs");
        let (_, pads) = q(json!({"tags": ["PAD"], "include_knobs": false})).await;
        assert_eq!(pads["returned"], 1);
        assert!(pads["results"][0].get("knobs").is_none());
        let (_, bright) = q(json!({"ranges": [{"field": "cutoff_hz", "min": 3000.0}]})).await;
        assert_eq!(bright["results"].as_array().map(|r| r.len()), Some(1));
        assert_eq!(bright["results"][0]["patch_name"], "Bright Lead");
        let (_, good) = q(json!({"min_rating": 3})).await;
        assert_eq!(good["matched"], 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The knobs query_atlas returns, passed to apply_semantic_patch as its patch, bring back the
    /// rated sound: every panel, not the mixer alone.
    #[tokio::test]
    async fn knobs_from_the_atlas_apply_as_the_rated_sound() {
        let (s, dir) = server("recall");
        s.engine().write(|st| {
            let mut k = st.semantic();
            for (p, cutoff) in k.panels.iter_mut().zip([0.2, 0.5, 0.8]) {
                p.cutoff = cutoff;
            }
            k.mixer.ch1_volume = 0.4;
            st.set_sound_live(&k);
        });
        let rated = s.engine().read(|st| st.semantic());
        let (err, v) = body(&s.rate_sound(args(json!({"rating": 5}))).await.unwrap());
        assert!(!err, "{v:#}");
        set_sound(&s, "Something else", 0.95);
        s.engine().write(|st| {
            let mut k = st.semantic();
            k.mixer.ch1_volume = 0.9;
            st.set_sound_live(&k);
        });
        assert_ne!(s.engine().read(|st| st.semantic()), rated);

        let (_, q) = body(&s.query_atlas(args(json!({}))).await.unwrap());
        let knobs = q["results"][0]["knobs"].clone();
        let call: crate::server::ApplySemanticPatchParams =
            serde_json::from_value(json!({"patch_name": "Recall", "patch": knobs})).expect("apply_semantic_patch takes the knobs");
        s.engine().write(|st| st.apply_semantic("Recall", &call.patch));
        let now = s.engine().read(|st| st.semantic());
        let cutoffs: Vec<f32> = now.panels.iter().map(|p| p.cutoff).collect();
        assert_eq!(cutoffs, rated.panels.iter().map(|p| p.cutoff).collect::<Vec<_>>(), "every panel comes back, not the mixer alone");
        assert_eq!(now, rated, "the whole rated sound comes back");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A refused rating writes nothing; a bad query names every problem; neither needs the lease.
    #[tokio::test]
    async fn refusals_write_nothing_and_name_the_problem() {
        let (s, dir) = server("refuse");
        let holder = ps3300_midi::Claimant { id: 9_999, label: "MCP session 9999 (other agent)".into() };
        s.engine().claim_control(&holder, true, std::time::Duration::ZERO).expect("nobody held it");
        for (a, want) in [
            (json!({"rating": 0}), "outside 1 to 5"),
            (json!({"rating": 3, "tags": [""]}), "a tag is empty"),
            (json!({"rating": 3, "atlas": "../escape.jsonl"}), "bare file name"),
        ] {
            let (err, v) = body(&s.rate_sound(args(a)).await.unwrap());
            assert!(err && v.as_str().unwrap().contains(want) && v.as_str().unwrap().contains("Nothing was written"), "{v}");
        }
        assert!(!dir.join("atlas").join("atlas.jsonl").exists() && !dir.join("escape.jsonl").exists());
        let (err, v) = body(&s.rate_sound(args(json!({"rating": 5}))).await.unwrap());
        assert!(!err, "another session's lease does not stop a rating: {v:#}");
        let (err, v) = body(&s.query_atlas(args(json!({"min_rating": 9, "ranges": [{"field": "cutoff", "max": 1.0}]}))).await.unwrap());
        let v = v.as_str().unwrap();
        assert!(err && v.contains("min_rating 9") && v.contains("no physical field \"cutoff\""), "{v}");
        let (err, v) = body(&s.query_atlas(args(json!({"this_unit_only": true}))).await.unwrap());
        assert!(err && v.as_str().unwrap().contains("unit is unknown"), "{v}");
        let (err, v) = body(&s.query_atlas(args(json!({"atlas": "other.jsonl"}))).await.unwrap());
        assert!(!err && v["ratings_in_atlas"] == 0 && v["note"].as_str().unwrap().contains("no ratings"), "{v:#}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn instrument_match_uses_measured_takes_and_keeps_the_live_patch() {
        let (s, dir) = server("match");
        let live = s.engine().live_patch();
        for (take, centroid_hz) in [(1, Some(800.)), (2, Some(400.)), (3, None)] {
            let point = ps3300_core::atlas::Explored {
                region: "warm".into(), run_started_unix_ms: 1, take, key: 60, hold_ms: 500,
                moved: Default::default(),
                descriptors: ps3300_core::atlas::Descriptors { verdict:"ok".into(), centroid_hz, ..Default::default() },
            };
            let mut e = AtlasEntry::explored(point, "Pad", s.engine().read(|st| st.semantic()), None, [None; 3], 1003).unwrap();
            s.atlas().append(None, &mut e, 1000 + u64::from(take)).unwrap();
        }
        let (err, q) = body(&s.query_atlas(args(json!({"sound_target":{"centroid_hz":400,"key":60},"limit":1}))).await.unwrap());
        assert!(!err, "{q}");
        assert_eq!(q["matched"], 2);
        assert_eq!(q["results"][0]["explored"]["take"], 2);
        assert_eq!(q["results"][0]["distance"], 0.0);
        assert_eq!(live, s.engine().live_patch());
        s.engine().shutdown();
        let _ = std::fs::remove_dir_all(dir);
    }

    /// query_atlas counts the atlas as ps3300://memory/taste does, under the same names: two
    /// ratings and one explore_region point are ratings_in_atlas 2 and explored_points 1 in both.
    #[tokio::test]
    async fn query_atlas_counts_ratings_and_explored_points_as_the_taste_resource_does() {
        let (s, dir) = server("counts");
        for rating in [3, 5] {
            set_sound(&s, "Pad", 0.4);
            let (err, v) = body(&s.rate_sound(args(json!({"rating": rating}))).await.unwrap());
            assert!(!err, "{v:#}");
        }
        let point = ps3300_core::atlas::Explored {
            region: "dark".into(),
            run_started_unix_ms: 1_000_000,
            take: 1,
            key: 60,
            hold_ms: 1000,
            moved: Default::default(),
            descriptors: Default::default(),
        };
        let mut e = AtlasEntry::explored(point, "Pad", s.engine().read(|st| st.semantic()), None, [None; 3], 1003).unwrap();
        s.atlas().append(None, &mut e, 1_000_003).unwrap();
        let (err, q) = body(&s.query_atlas(args(json!({"include_knobs": false}))).await.unwrap());
        assert!(!err, "{q:#}");
        let taste = crate::resources::taste(s.atlas());
        for key in ["ratings_in_atlas", "explored_points"] {
            assert_eq!(q[key], taste[key], "{key}: query_atlas {q:#} against the resource {taste:#}");
        }
        assert_eq!((q["ratings_in_atlas"].as_u64(), q["explored_points"].as_u64()), (Some(2), Some(1)), "{q:#}");
        assert!(q.get("note").is_none(), "the atlas holds ratings: {q:#}");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A long atlas holds up nothing else: while rate_sound, query_atlas and explore_region's start
    /// wait for the file, the runtime's one thread runs other work. The file is a FIFO, so its read
    /// waits until a writer opens it, and the writer waits for that other work. Seen failing with
    /// `on_atlas` running its closure where it is called: the other work never ran in the 20 s the
    /// writer gives it. The scan covers explore_region's stored points, which a job writes.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_atlas_is_read_and_written_off_the_runtime() {
        let (s, dir) = server("fifo");
        std::fs::create_dir_all(dir.join("atlas")).unwrap();
        for tool in ["query_atlas", "explore_region", "rate_sound"] {
            let fifo = dir.join("atlas").join(format!("{tool}.jsonl"));
            assert!(std::process::Command::new("mkfifo").arg(&fifo).status().expect("run mkfifo").success());
            let (tick, ticked) = std::sync::mpsc::channel();
            let (answered, over) = std::sync::mpsc::channel::<()>();
            let writer = std::thread::spawn(move || {
                let ran = ticked.recv_timeout(std::time::Duration::from_secs(20)).is_ok();
                // Opened and closed until the call has answered: a reader that wakes only after one
                // close has missed that writer, and waits for the next. Open to read as well, so
                // this never waits for a reader.
                loop {
                    let held = std::fs::OpenOptions::new().read(true).write(true).open(&fifo);
                    std::thread::sleep(std::time::Duration::from_millis(5));
                    drop(held);
                    if over.recv_timeout(std::time::Duration::from_millis(5)) != Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
                        return ran;
                    }
                }
            });
            let name = format!("{tool}.jsonl");
            let asked = async {
                match tool {
                    "query_atlas" => s.query_atlas(args(json!({ "atlas": name }))).await,
                    "rate_sound" => s.rate_sound(args(json!({ "rating": 3, "atlas": name }))).await,
                    // Whether it then starts its job does not matter here.
                    _ => s.explore_region(args(json!({ "params": [{ "field": "panel_1.cutoff" }], "atlas": name }))).await,
                }
            };
            let (answer, _) = tokio::join!(asked, async { tick.send(()) });
            drop(answered);
            assert!(writer.join().unwrap(), "{tool} held the runtime's thread while it read the atlas");
            let (err, v) = body(&answer.unwrap());
            assert!(tool == "explore_region" || !err, "{tool}: {v:#}");
        }
        for (file, text) in [("atlas_tools.rs", include_str!("atlas_tools.rs")), ("region_tools.rs", include_str!("region_tools.rs"))] {
            let code: String = text.split("#[cfg(test)]").next().unwrap().split_whitespace().collect();
            for inline in [".atlas().append(", ".atlas().read("] {
                assert!(!code.contains(inline), "{file} calls {inline} where it stands, not through on_atlas");
            }
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A rating keeps the minutes since power-on its call gave, on its atlas line, and a figure
    /// that cannot be minutes is refused with nothing written.
    #[tokio::test]
    async fn a_rating_keeps_the_minutes_since_power_on() {
        let (s, dir) = server("minutes");
        set_sound(&s, "Pad", 0.4);
        let (err, v) = body(&s.rate_sound(args(json!({"rating": 4, "minutes_since_power_on": 75.5}))).await.unwrap());
        assert!(!err && v["minutes_since_power_on"] == 75.5, "{v:#}");
        let (err, v) = body(&s.rate_sound(args(json!({"rating": 4, "minutes_since_power_on": -3.0}))).await.unwrap());
        assert!(err && v.as_str().is_some_and(|t| t.contains("minutes_since_power_on -3 is outside") && t.contains("Nothing was written")), "{v:#}");
        let lines = s.atlas().read(None).unwrap().entries;
        assert_eq!(lines.iter().map(|e| e.minutes_since_power_on).collect::<Vec<_>>(), [Some(75.5)], "one line, with its minutes");
        let _ = std::fs::remove_dir_all(dir);
    }
}
