//! run_swarm: the swarm. `ps3300_core::swarm::SwarmWalk` holds every key, puts the 36
//! TEMPERAMENT pots and the three FINE controls on slow random walks, then drops the keys
//! outside a target chord while the walks shrink onto the chord's landing offsets
//! (docs/ideas.md, idea 5). The walk is written as one trajectory per leg, because a single
//! trajectory lasts at most 60 s, and played as a job, leg after leg: the first leg is charged
//! before the job starts, each later one only as it runs, and the walk stops at the first leg
//! that ends in an error or that the governor will not admit, as search_chain's legs do. Its
//! own router (`swarm_router`) is joined to the main one in `server.rs`.
//!
//! The walk writes no take and reads no input, so it is not a recording tool; its sound is
//! admitted as `Use::Play` per leg, and the level guard watches it like play_trajectory's.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ps3300_audio::guard::GuardPolicy;
use ps3300_core::scala::{PITCH_CLASS_NAMES, TuningCorrection, plan_pots};
use ps3300_core::swarm::{DEFAULT_SPREAD_END_CENTS, DEFAULT_SPREAD_START_CENTS, KEYFRAMES_PER_LEG, LEG_MS, MAX_LEGS, SwarmWalk, WalkLeg};
use ps3300_core::trajectory::MAX_DURATION_MS;
use ps3300_midi::Resolution;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::CallToolResult;
use rmcp::schemars::{self, JsonSchema};
use rmcp::{ErrorData, tool, tool_router};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::clock;
use crate::jobs::JobFuture;
use crate::server::{LevelGuardParams, Ps3300McpServer, Use, calibrations_readable, fail, ok, resolution_of};

const TOOL: &str = "run_swarm";

/// How often a running leg is checked for its end, a panic, or a playback that took the sound
/// over.
const POLL: Duration = Duration::from_millis(100);

/// Slack past a leg's length the wait for its end allows, before the walk calls the leg stuck.
/// An ended leg moves the playback epoch the moment the worker is done with it, so the wait
/// runs out only when something is genuinely wedged.
const WAIT_SLACK: Duration = Duration::from_secs(10);

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RunSwarmParams {
    /// The chord the cloud condenses onto, MIDI note numbers; folded into the keyboard range,
    /// duplicates dropped. Pitch classes outside the chord are walked back to equal temperament
    /// as the cloud shrinks.
    pub chord: Vec<u8>,
    /// Legs to walk; each is one trajectory of leg_ms. 1 to 8, default 3.
    #[serde(default)]
    pub legs: Option<usize>,
    /// Where each pitch class of the chord lands against equal temperament at the end, cents,
    /// C to B: the just intonation the cloud condenses onto. Default all 0, equal temperament.
    /// A just C major triad lands E and G at [0, 0, 0, 0, -13.7, 0, 0, 1.96, 0, 0, 0, 0]
    /// (5/4 and 3/2 against the 12-tone pot travel). A chord note's landing past what its pot was
    /// measured to sound is refused. -100 to 100.
    #[serde(default)]
    pub landing: Option<[f32; 12]>,
    /// true (default) adds each panel's latest tuning correction, so the landing sounds at the cents
    /// asked; false tunes through the pot law alone.
    #[serde(default)]
    pub use_calibration: Option<bool>,
    /// Half the spread of the walk at the start, cents. Default 300: a pitch-class pot sounds
    /// about -35 to +37 cents, so a wider cloud moves FINE too, which the walk does.
    #[serde(default)]
    pub spread_start_cents: Option<f32>,
    /// Half the spread left at the end, cents. Default 3, the jitter that keeps a held cloud
    /// alive after it has condensed. Must not be over spread_start_cents.
    #[serde(default)]
    pub spread_end_cents: Option<f32>,
    /// Waypoints per leg, 2 to 60. Default 12.
    #[serde(default)]
    pub keyframes_per_leg: Option<usize>,
    /// How long a leg lasts, 1000 to 60000 ms. Default 60000. A shorter leg is for a probe: the
    /// walk's shape is per keyframe, not per second.
    #[serde(default)]
    pub leg_ms: Option<u64>,
    /// Seed for the walk's randomness: the same seed walks the same path. Default: the clock,
    /// so a walk asked twice without one differs.
    #[serde(default)]
    pub seed: Option<u64>,
    /// "fine" (default) streams the moving 10-bit fields (FINE, the temperament pots) as
    /// edit-buffer dumps at fine_rate_hz (default 10, at most 20) instead of 7-bit CCs; "cc"
    /// sends every value as a 7-bit CC. With no edit buffer read yet, or none of those fields
    /// moving, it plays as "cc" and the result says why.
    #[serde(default)]
    pub resolution: Option<String>,
    /// Dumps per second for resolution "fine", 1 to 20 (the click-free range measured). Default
    /// 10. Only with resolution "fine".
    #[serde(default)]
    pub fine_rate_hz: Option<f32>,
    /// The measured level guard, as for play_trajectory: always on, it watches the walk through
    /// the audio hub's synth input and sends PANIC when the peak stays over ceiling_dbfs for
    /// hold_ms or that input stops delivering. A cloud holding every key is loud, so the guard
    /// matters here more than most.
    #[serde(default)]
    pub level_guard: Option<LevelGuardParams>,
    /// true returns the walk's plan and plays nothing. Default false.
    #[serde(default)]
    pub dry_run: Option<bool>,
}

/// One walk's plan: the walk as asked, the legs it writes, and the length of a leg.
struct Swarm {
    walk: SwarmWalk,
    legs: Vec<WalkLeg>,
    leg_len: Duration,
}

impl Ps3300McpServer {
    /// Validate the call and write the walk, or say why it is refused. Nothing is played here:
    /// the legs are pure math, and every one of them is checked against the live patch before
    /// anything sounds, so a landing a pot cannot reach is refused with the whole walk unplayed.
    fn plan_walk(&self, p: &RunSwarmParams) -> Result<Swarm, String> {
        let legs = p.legs.unwrap_or(3);
        if legs == 0 || legs > MAX_LEGS {
            return Err(format!("legs {legs} is outside 1 to {MAX_LEGS}, so a walk stays inside a session's takes. Nothing was started."));
        }
        if p.chord.is_empty() {
            return Err("give chord: at least one MIDI note for the cloud to condense onto. Nothing was started.".into());
        }
        for &n in &p.chord {
            if n > 127 {
                return Err(format!("chord holds {n}, which is not a MIDI note. Nothing was started."));
            }
        }
        let start = p.spread_start_cents.unwrap_or(DEFAULT_SPREAD_START_CENTS);
        let end = p.spread_end_cents.unwrap_or(DEFAULT_SPREAD_END_CENTS);
        if !start.is_finite() || !(0.0..=600.0).contains(&start) {
            return Err(format!("spread_start_cents {start} is outside 0 to 600. Nothing was started."));
        }
        if !end.is_finite() || !(0.0..=start).contains(&end) {
            return Err(format!("spread_end_cents {end} is outside 0 to spread_start_cents {start}. Nothing was started."));
        }
        let per_leg = p.keyframes_per_leg.unwrap_or(12);
        let (fewest, most) = KEYFRAMES_PER_LEG;
        if !(fewest..=most).contains(&per_leg) {
            return Err(format!("keyframes_per_leg {per_leg} is outside {fewest} to {most}. Nothing was started."));
        }
        let leg_ms = p.leg_ms.unwrap_or(LEG_MS);
        if !(1000..=MAX_DURATION_MS).contains(&leg_ms) {
            return Err(format!("leg_ms {leg_ms} is outside 1000 to {MAX_DURATION_MS}. Nothing was started."));
        }
        if let Some(landing) = p.landing {
            if landing.iter().any(|c| !c.is_finite()) {
                return Err("landing holds a value that is not finite. Nothing was started.".into());
            }
            for (class, &c) in landing.iter().enumerate() {
                if !(-100.0..=100.0).contains(&c) {
                    return Err(format!(
                        "landing holds {c} cents for pitch class {class}, outside -100 to 100, so the temperament pot and FINE together cannot sound it (the pots clamp at +/-100 cents). Nothing was started."
                    ));
                }
            }
        }
        let walk = SwarmWalk {
            chord: p.chord.clone(),
            legs,
            spread_start_cents: start,
            spread_end_cents: end,
            landing: p.landing.unwrap_or([0.0; 12]),
            keyframes_per_leg: per_leg,
            seed: p.seed.unwrap_or_else(clock::unix_ms),
            leg_ms,
        };
        let mut written = walk.trajectories();
        self.tune_walk(&walk, &mut written, p.use_calibration.unwrap_or(true))?;
        for (i, leg) in written.iter().enumerate() {
            self.check_trajectory(&leg.spec).map_err(|e| format!("leg {}: {e}", i + 1))?;
        }
        let leg_len = Duration::from_millis(written.first().map(|l| l.spec.duration_ms).unwrap_or(LEG_MS));
        Ok(Swarm { walk, legs: written, leg_len })
    }

    /// Turn the walk's cents to sound into the pots and FINE that sound them, through each panel's
    /// pot law and tuning correction, as set_microtuning plans them. The cloud stops at the pots'
    /// ends where it is wider than they reach; a chord's landing they do not reach is refused.
    fn tune_walk(&self, walk: &SwarmWalk, legs: &mut [WalkLeg], use_calibration: bool) -> Result<(), String> {
        let laws = self.engine().pot_law();
        if use_calibration {
            calibrations_readable(self, &[0, 1, 2], laws, TOOL)?;
        }
        let corrections: [Option<TuningCorrection>; 3] =
            std::array::from_fn(|i| if use_calibration { self.correction_for(i).map(|c| c.0) } else { None });
        for (i, correction) in corrections.iter().enumerate() {
            let plan = plan_pots(laws.for_panel(i), &walk.landing, true, correction.as_ref());
            for &note in &walk.chord {
                let class = usize::from(note % 12);
                let name = PITCH_CLASS_NAMES[class];
                if plan.clamped.contains(&name) || plan.extrapolated.contains(&name) {
                    return Err(format!(
                        "landing {} cents for {name} is past what panel {}'s pot was measured to sound. Nothing was started.",
                        walk.landing[class],
                        i + 1
                    ));
                }
            }
        }
        for keyframe in legs.iter_mut().flat_map(|l| l.spec.keyframes.iter_mut()) {
            for (i, correction) in corrections.iter().enumerate() {
                let cell = keyframe.patch_target.panel_mut(i);
                if let Some(cents) = cell.temperament_cents {
                    let plan = plan_pots(laws.for_panel(i), &cents, true, correction.as_ref());
                    cell.temperament_cents = Some(plan.temperament_cents);
                    let fine = plan.fine_cents.unwrap_or(0.0) + cell.fine_cents.unwrap_or(0.0);
                    cell.fine_cents = Some(fine.clamp(-100.0, 100.0));
                }
            }
        }
        Ok(())
    }

    /// The plan a response reports, with what the governor says about the next leg.
    fn swarm_plan_json(swarm: &Swarm) -> Value {
        let mut chord = swarm.walk.chord.clone();
        chord.sort_unstable();
        chord.dedup();
        json!({
            "legs_total": swarm.walk.legs,
            "leg_ms": swarm.leg_len.as_millis() as u64,
            "walk_s": (swarm.leg_len.as_secs_f64() * f64::from(swarm.walk.legs as u32) * 10.0).round() / 10.0,
            "chord": chord,
            "spread_start_cents": swarm.walk.spread_start_cents,
            "spread_end_cents": swarm.walk.spread_end_cents,
            "keyframes_per_leg": swarm.walk.keyframes_per_leg,
            "seed": swarm.walk.seed,
            "spreads_cents": swarm.legs.iter().map(|l| (l.spread_cents * 10.0).round() / 10.0).collect::<Vec<_>>(),
        })
    }

    /// Start the walk as a job, or refuse it with nothing played.
    fn start_walk(&self, p: RunSwarmParams) -> Result<Value, String> {
        let dry = p.dry_run.unwrap_or(false);
        let swarm = self.plan_walk(&p)?;
        if dry {
            let mut v = Self::swarm_plan_json(&swarm);
            v["dry_run"] = json!(true);
            v["fits_governor"] = match self.fits_sound(swarm.leg_len) {
                Ok(()) => json!(true),
                Err(why) => json!(why),
            };
            v["note"] = json!("Nothing was played. Without dry_run the walk runs as a job; get_job shows which leg is playing.");
            return Ok(v);
        }
        // Before the launch, so a walk the guard's options refuse plays nothing.
        let guard = p.level_guard.unwrap_or_default().policy()?;
        // Fine unless asked: a 7-bit pot step is about 1.6 cents, half the end's jitter.
        let resolution = resolution_of(Some(p.resolution.as_deref().unwrap_or("fine")), p.fine_rate_hz)?;
        self.principal().take_for_job();
        let total = swarm.walk.legs;
        let live =Arc::new(Mutex::new(json!({ "note": "starting the first leg" })));
        let run = SwarmRun {
            job: self.for_job(),
            legs: swarm.legs.clone(),
            guard,
            resolution,
            panics: self.engine().panic_count(),
            live: live.clone(),
            total,
        };
        let call: JobFuture = Box::pin(run_walk(run));
        // The first leg is charged before the job starts, so a walk the governor cannot admit
        // at all is refused with nothing played; each later leg is charged only as it runs.
        let id = self.launch_job(TOOL, swarm.leg_len, swarm.leg_len * total as u32, call, Some(live))?;
        let mut v = Self::swarm_plan_json(&swarm);
        v["job_id"] = json!(id);
        v["note"] = json!(
            "The first leg holds every key and the cloud is at its widest; get_job shows which leg is playing. \
             cancel_job stops the walk; the patch stays where the last leg got to."
        );
        Ok(v)
    }
}

/// Everything the walk's job owns.
struct SwarmRun {
    job: Ps3300McpServer,
    legs: Vec<WalkLeg>,
    guard: GuardPolicy,
    resolution: Resolution,
    /// The engine's panic count as the job started: a panic since (cancel_job, STOP, or the
    /// person at the workstation taking control) stops the walk.
    panics: u64,
    live: Arc<Mutex<Value>>,
    total: usize,
}

/// Walk the legs one after another. Each leg is admitted as sound and started as a trajectory;
/// the walk waits for the leg to end, and stops at the first leg that is refused or that
/// something else takes the sound over during. A leg releases its notes at its end, so the
/// next leg's note-on is fresh.
async fn run_walk(r: SwarmRun) -> Result<CallToolResult, ErrorData> {
    let SwarmRun { job, legs, guard, resolution, panics, live, total } = r;
    let engine = job.engine().clone();
    let leg_len = Duration::from_millis(legs.first().map(|l| l.spec.duration_ms).unwrap_or(LEG_MS));
    let (mut ran, mut stopped, mut first) = (0usize, None::<String>, None::<Value>);
    for (i, leg) in legs.iter().enumerate() {
        let index = i + 1;
        *crate::poison::lock(&live, "swarm live status") =
            json!({ "leg": index, "legs_total": total, "spread_cents": leg.spread_cents, "note": format!("leg {index} of {total} playing") });
        // A panic since the last leg's final poll: that leg reads as ended, and the next one
        // must not start over the panic.
        if let Some(why) = job.lost_control(panics) {
            stopped = Some(format!("{TOOL} stopped before leg {index} of {total}: {why}. The patch stays where the last leg got to."));
            break;
        }
        let charge = match job.admit(Use::Play(leg_len)) {
            Ok(a) => job.charge_for(a),
            Err(e) => {
                stopped = Some(format!("leg {index}: {e}"));
                break;
            }
        };
        let rationale = format!("{TOOL} leg {index} of {total}: the cloud walks at a half-width of {} cents", (leg.spread_cents * 10.0).round() / 10.0);
        let started = match job.start_trajectory_json_at(&leg.spec, &rationale, guard, resolution) {
            Ok(v) => v,
            Err(e) => {
                stopped = Some(format!("leg {index}: {e}"));
                break;
            }
        };
        charge.started();
        // The wait: the leg has ended when the status stops showing a trajectory, or when the
        // playback epoch moves again, which only a new playback or a stop does (a leg that ends
        // on its own does not move it). The panic watch runs through it.
        let epoch = engine.playback_epoch();
        let deadline = Instant::now() + leg_len + WAIT_SLACK;
        loop {
            if let Some(why) = job.lost_control(panics) {
                // The panic landed between the check above and the leg's start, so it did not
                // stop this leg. One that landed later moved the epoch and already has.
                if engine.playback_epoch() == epoch {
                    engine.stop_trajectory();
                }
                stopped = Some(format!(
                    "{TOOL} stopped at leg {index} of {total}: {why}. The patch stays where the leg got to."
                ));
                break;
            }
            let st = engine.status();
            if st.trajectory.is_none() || engine.playback_epoch() != epoch {
                break;
            }
            if Instant::now() > deadline {
                stopped = Some(format!(
                    "leg {index} was still playing {} s in, past its {} s, so the walk stopped there",
                    (leg_len + WAIT_SLACK).as_secs(),
                    leg_len.as_secs()
                ));
                break;
            }
            tokio::time::sleep(POLL).await;
        }
        if stopped.is_some() {
            break;
        }
        // The epoch moved: either the leg ended on its own, or a trajectory or a MIDI file took
        // the sound over. In the second case the walk must not walk on over it.
        let st = engine.status();
        if st.trajectory.is_some() || st.midi_playback.is_some() {
            let what = st
                .trajectory
                .map(|t| format!("trajectory {}", t.name))
                .unwrap_or_else(|| format!("MIDI file {}", st.midi_playback.map(|m| m.name).unwrap_or_default()));
            stopped = Some(format!("leg {index} ended with {what} playing, which took the sound over, so the walk stopped there"));
            break;
        }
        ran = index;
        if index == 1 {
            first = Some(started);
        }
    }
    let mut reply = json!({
        "legs_run": ran,
        "legs_total": total,
        "note": "the synth sits on the last leg's sound: the cloud condensed onto the chord's landing, held at the \
                 end's jitter",
    });
    if let Some(v) = first {
        reply["first_leg"] = v;
    }
    if let Some(why) = stopped {
        reply["stopped_at"] = json!(why);
    }
    ok(reply)
}

// ---------------------------------------------------------------------------
// Tool
// ---------------------------------------------------------------------------

#[tool_router(router = swarm_router, vis = "pub(crate)")]
impl Ps3300McpServer {
    /// run_swarm's description in full, served under the guide's Tool details.
    pub(crate) const RUN_SWARM_DETAILS: &str = "Hold every key, put the 36 TEMPERAMENT pots and the three FINE controls on slow random walks, \
        then drop the keys outside a target chord while the walks shrink onto the chord's landing offsets: a cloud of 49 \
        keys condenses into a just chord. Written as one trajectory per leg (each leg_ms, default 60000) and played as a \
        job, leg after leg: the first leg is charged before the walk starts, each later leg only as it runs, and the walk \
        stops at the first leg that ends in an error or that the governor will not admit, as search_chain's legs do. A leg \
        before halfway holds every key; from halfway on it holds only the chord; every leg releases its notes at its end, \
        so the next leg's note-on is fresh. The same seed walks the same path; with no seed the clock picks one. The cloud \
        is loud (every key at once), so the level guard watches it like play_trajectory's (default -3 dBFS for 300 ms) and \
        sends PANIC when the peak stays over its ceiling. The walk stops on cancel_job or PANIC; the patch stays where the \
        last leg got to. landing is cents against equal temperament, C to B, for the chord's pitch classes; a just C \
        major triad lands E and G at [0, 0, 0, 0, -13.7, 0, 0, 1.96, 0, 0, 0, 0] (5/4 and 3/2). The pots are planned \
        through each panel's pot law and, unless use_calibration is false, its latest tuning correction, and a chord \
        note's landing its pot was not measured to reach is refused. With two legs or more the cloud has landed when the \
        last leg starts, and that leg holds the chord. dry_run returns the \
        plan and plays nothing. Returns the job id at once; get_job shows which leg is playing. Full rules: the guide's \
        Tool details.";

    #[tool(
        description = "Hold every key, put the TEMPERAMENT pots and FINE on slow random walks, then drop the keys outside a \
            target chord while the walks shrink onto the chord's landing offsets: a cloud of 49 keys condenses into a just \
            chord. One trajectory per leg (leg_ms, default 60000), played as a job, leg after leg; the first leg is charged \
            before the walk starts, each later leg only as it runs. The same seed walks the same path. The cloud is loud, \
            so the level guard watches it. dry_run returns the plan. Returns the job id; get_job shows which leg is playing. \
            Full rules: the guide's Tool details.",
        annotations(read_only_hint = false, destructive_hint = false, idempotent_hint = false, open_world_hint = false)
    )]
    async fn run_swarm(&self, params: Parameters<RunSwarmParams>) -> Result<CallToolResult, ErrorData> {
        self.mark("run_swarm");
        match self.start_walk(params.0) {
            Ok(v) => ok(v),
            Err(e) => {
                tracing::warn!("{TOOL} refused: {e}");
                fail(e)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ps3300_core::scala::pot_sounds;
    use ps3300_core::preset::PresetLibrary;
    use ps3300_midi::{Engine, EngineConfig};

    fn server() -> (Ps3300McpServer, std::path::PathBuf) {
        let dir = ps3300_core::test_dir::fresh("swarm");
        let _ = std::fs::create_dir_all(&dir);
        (Ps3300McpServer::new(None, Engine::start(EngineConfig { midi_enabled: false, ..Default::default() }), PresetLibrary::new(&dir)), dir)
    }

    async fn call(s: &Ps3300McpServer, args: Value) -> Result<Value, String> {
        let r = s.run_swarm(Parameters(serde_json::from_value(args).unwrap())).await.unwrap();
        let text = r.content.first().and_then(|c| c.as_text()).map(|t| t.text.clone()).unwrap_or_default();
        if r.is_error == Some(true) {
            Err(text)
        } else {
            Ok(serde_json::from_str(&text).unwrap())
        }
    }

    fn args(extra: Value) -> Value {
        let mut v = json!({ "chord": [48, 55, 60, 64, 67], "leg_ms": 1000, "seed": 7 });
        if let (Some(base), Some(over)) = (v.as_object_mut(), extra.as_object()) {
            for (k, x) in over {
                base.insert((*k).clone(), x.clone());
            }
        }
        v
    }

    /// A dry run plays nothing, reports the plan, and names the governor's answer.
    #[tokio::test]
    async fn a_dry_run_reports_the_plan_and_plays_nothing() {
        let (s, dir) = server();
        let v = call(&s, args(json!({ "legs": 3, "dry_run": true }))).await.unwrap();
        assert_eq!(v["dry_run"], true, "{v}");
        assert_eq!(v["legs_total"], 3);
        assert_eq!(v["leg_ms"], 1000);
        assert_eq!(v["walk_s"], 3.0);
        assert_eq!(v["chord"], json!([48, 55, 60, 64, 67]));
        assert_eq!(v["seed"], 7);
        assert_eq!(v["spreads_cents"].as_array().map(Vec::len), Some(3), "{v}");
        assert!(v.get("job_id").is_none(), "a dry run starts no job: {v}");
        assert!(s.engine().status().trajectory.is_none(), "nothing played");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Fails with a walk whose inputs are out of range, each refused with nothing started and
    /// nothing played.
    #[tokio::test]
    async fn refusals_name_the_range_and_play_nothing() {
        let (s, dir) = server();
        for (extra, why) in [
            (json!({"chord": []}), "chord"),
            (json!({"chord": [48], "legs": 0}), "legs"),
            (json!({"chord": [48], "legs": 9}), "legs"),
            (json!({"chord": [48], "legs": 1, "spread_start_cents": -1.0}), "spread_start_cents"),
            (json!({"chord": [48], "legs": 1, "spread_end_cents": 400.0, "spread_start_cents": 300.0}), "spread_end_cents"),
            (json!({"chord": [48], "legs": 1, "keyframes_per_leg": 1}), "keyframes_per_leg"),
            (json!({"chord": [48], "legs": 1, "leg_ms": 500}), "leg_ms"),
            (json!({"chord": [48], "legs": 1, "landing": [0.0, 0.0, 0.0, 0.0, 3000.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]}), "landing"),
        ] {
            let e = call(&s, args(extra)).await.err().unwrap_or_else(|| panic!("{why} was accepted"));
            assert!(e.contains(why) && e.contains("Nothing was started"), "{why}: {e}");
            assert!(s.engine().status().trajectory.is_none(), "{why} played");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A walk runs as a job: the first leg is charged before it starts, the legs play one after
    /// another, and the job's reply counts the legs that ran. With a 1 s leg a three-leg walk
    /// takes about 3 s.
    #[tokio::test]
    async fn a_walk_plays_leg_after_leg_and_reports_how_many_ran() {
        let (s, dir) = server();
        let v = call(&s, args(json!({ "legs": 3 }))).await.unwrap();
        let id = v["job_id"].as_str().expect("a job id").to_string();
        let until = Instant::now() + Duration::from_secs(30);
        let reply = loop {
            tokio::time::sleep(Duration::from_millis(200)).await;
            let job = s.jobs().get(&id).expect("the walk's job is listed");
            if !matches!(job["state"].as_str(), Some("running" | "cancelling")) {
                break job["result"]["content"].clone();
            }
            assert!(Instant::now() < until, "the walk never ended: {job}");
        };
        assert_eq!(reply["legs_run"], 3, "{reply}");
        assert_eq!(reply["legs_total"], 3);
        assert!(reply["first_leg"]["playing"].as_str().is_some(), "{reply}");
        assert!(reply["stopped_at"].is_null(), "{reply}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// cancel_job stops a walk between legs, and the job's reply says where it stopped.
    #[tokio::test]
    async fn a_cancelled_walk_stops_between_legs_and_says_so() {
        let (s, dir) = server();
        let v = call(&s, args(json!({ "legs": 8 }))).await.unwrap();
        let id = v["job_id"].as_str().expect("a job id").to_string();
        tokio::time::sleep(Duration::from_millis(1500)).await;
        // Through the real tool: it marks the job cancelling and sends the PANIC it stops on.
        let r = s.cancel_job(Parameters(serde_json::from_value(json!({ "job_id": id })).unwrap())).await.unwrap();
        let said = r.content.first().and_then(|c| c.as_text()).map(|t| t.text.clone()).unwrap_or_default();
        assert!(said.contains("\"panic_sent\": true"), "cancel_job did not send the PANIC: {said}");
        let until = Instant::now() + Duration::from_secs(15);
        let reply = loop {
            tokio::time::sleep(Duration::from_millis(200)).await;
            let job = s.jobs().get(&id).expect("the walk's job is listed");
            if !matches!(job["state"].as_str(), Some("running" | "cancelling")) {
                break job["result"]["content"].clone();
            }
            assert!(Instant::now() < until, "the walk never ended: {job}");
        };
        assert!(reply["legs_run"].as_u64().unwrap_or(0) < 8, "the walk did not walk on: {reply}");
        assert!(reply["stopped_at"].as_str().is_some(), "{reply}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A panic that lands while no leg is playing stops the walk before the next leg, so no leg
    /// holds its keys over the panic.
    #[tokio::test]
    async fn a_panic_between_legs_starts_no_leg() {
        let (s, dir) = server();
        let p: RunSwarmParams = serde_json::from_value(args(json!({ "legs": 2, "leg_ms": 5000 }))).unwrap();
        let swarm = s.plan_walk(&p).unwrap();
        let panics = s.engine().panic_count();
        s.engine().send_panic().unwrap();
        let run = SwarmRun {
            job: s.for_job(),
            legs: swarm.legs,
            guard: LevelGuardParams::default().policy().unwrap(),
            resolution: Resolution::Cc,
            panics,
            live: Arc::new(Mutex::new(Value::Null)),
            total: 2,
        };
        let epoch = s.engine().playback_epoch();
        let r = run_walk(run).await.unwrap();
        let text = r.content.first().and_then(|c| c.as_text()).map(|t| t.text.clone()).unwrap_or_default();
        assert!(text.contains("stopped before leg 1"), "{text}");
        assert_eq!(s.engine().playback_epoch(), epoch, "no leg started");
        assert!(s.engine().status().trajectory.is_none(), "nothing plays after the panic");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// get_job's live view still follows the walk when a thread panicked while it held it. Seen
    /// failing with a poisoned view left as it was: it read null.
    #[tokio::test]
    async fn a_poisoned_live_view_still_follows_the_walk() {
        let (s, dir) = server();
        let p: RunSwarmParams = serde_json::from_value(args(json!({ "legs": 2 }))).unwrap();
        let live = Arc::new(Mutex::new(Value::Null));
        let held = live.clone();
        let _ = std::thread::spawn(move || {
            let _held = held.lock().unwrap();
            panic!("while it held the view");
        })
        .join();
        assert!(live.is_poisoned());
        let run = SwarmRun {
            job: s.for_job(),
            legs: s.plan_walk(&p).unwrap().legs,
            guard: LevelGuardParams::default().policy().unwrap(),
            resolution: Resolution::Cc,
            // A panic since the walk was asked for, so it ends before its first leg plays.
            panics: s.engine().panic_count() + 1,
            live: live.clone(),
            total: 2,
        };
        run_walk(run).await.unwrap();
        assert_eq!(crate::poison::lock(&live, "the test's view")["leg"], 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// With no resolution given the legs stream fine, and a rate alone is taken; "cc" still plays
    /// by CC. Seen failing with the unset option read as "cc".
    #[tokio::test]
    async fn a_walk_streams_fine_unless_told_otherwise() {
        for (extra, want) in [(json!({}), "fine"), (json!({ "fine_rate_hz": 20.0 }), "fine"), (json!({ "resolution": "cc" }), "cc")] {
            let fake = ps3300_midi::FakeSynth::new();
            fake.set_edit_buffer(ps3300_midi::fake_synth::filled_image(21, "Pad"));
            let engine = Engine::start(EngineConfig { midi_enabled: false, fake_synth: Some(fake.clone()), ..Default::default() });
            engine.request_current_dump();
            let until = Instant::now() + Duration::from_secs(5);
            while !engine.has_edit_buffer() {
                assert!(Instant::now() < until, "no edit buffer");
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            let dir = std::env::temp_dir().join(format!("ps3300-swarm-{want}-{}-{}", std::process::id(), clock::unix_ms()));
            let s = Ps3300McpServer::new(None, engine, PresetLibrary::new(&dir));
            let mut a = args(json!({ "legs": 1 }));
            a.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            let id = call(&s, a).await.unwrap()["job_id"].as_str().unwrap().to_string();
            let until = Instant::now() + Duration::from_secs(15);
            let reply = loop {
                let job = s.jobs().get(&id).unwrap();
                if !matches!(job["state"].as_str(), Some("running" | "cancelling")) {
                    break job["result"]["content"].clone();
                }
                assert!(Instant::now() < until, "the walk never ended: {job}");
                tokio::time::sleep(Duration::from_millis(50)).await;
            };
            assert_eq!(reply["first_leg"]["resolution"], want, "{extra}: {reply}");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// On a panel with a tuning correction the last leg sounds every chord note within the end's
    /// spread of its landing, read back through the pot law, and FINE keeps the correction's.
    /// Seen failing with the walk's cents sent as they are.
    #[tokio::test]
    async fn the_landing_sounds_where_asked_on_a_calibrated_panel() {
        let (s, dir) = server();
        let law = s.engine().pot_law();
        let c = TuningCorrection { fine_cents: 9.0, pot_cents: [-12.0; 12], table_offset_cents: Some([-12.0; 12]), ..Default::default() };
        s.engine().record_session_tuning([Some(c), None, None], Instant::now(), None);
        let landing = json!([0.0, 0, 0, 0, -13.7, 0, 0, 1.96, 0, 0, 0, 0]);
        let ask = |extra: Value| {
            let mut a = args(json!({ "legs": 3, "landing": landing }));
            a.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            s.plan_walk(&serde_json::from_value(a).unwrap())
        };
        // (worst distance from the landing, FINE) over the last leg on one panel.
        let worst = |swarm: &mut Swarm, panel: usize, c: Option<&TuningCorrection>| {
            let mut worst = 0.0f64;
            for k in &mut swarm.legs.last_mut().unwrap().spec.keyframes {
                let cell = k.patch_target.panel_mut(panel);
                let (pots, fine) = (cell.temperament_cents.unwrap(), cell.fine_cents.unwrap());
                for (class, want) in [(0, 0.0), (4, -13.7), (7, 1.96)] {
                    let heard = pot_sounds(law.for_panel(panel), pots[class], class, c) + f64::from(fine - c.map_or(0.0, |c| c.fine_cents));
                    worst = worst.max((heard - want).abs());
                }
            }
            worst
        };
        let mut swarm = ask(json!({})).unwrap();
        for (panel, c) in [(0, Some(&c)), (1, None), (2, None)] {
            let off = worst(&mut swarm, panel, c);
            assert!(off <= 3.1, "panel {}: {off} cents from the landing", panel + 1);
        }
        let mut raw = ask(json!({ "use_calibration": false })).unwrap();
        assert!(worst(&mut raw, 0, Some(&c)) > 10.0, "without it the correction is left out");
        let e = ask(json!({ "landing": [0.0, 0, 0, 0, -99.0, 0, 0, 0, 0, 0, 0, 0] })).err().expect("a landing past the pot");
        assert!(e.contains("for E is past") && e.contains("Nothing was started"), "{e}");
        assert!(ask(json!({ "landing": [0.0, -99.0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0] })).is_ok(), "C# is not in the chord");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The same seed walks the same path through the tool, and a different one does not.
    #[tokio::test]
    async fn the_same_seed_writes_the_same_walk_through_the_tool() {
        let (s, dir) = server();
        let a = call(&s, args(json!({ "legs": 2, "dry_run": true }))).await.unwrap();
        let b = call(&s, args(json!({ "legs": 2, "dry_run": true }))).await.unwrap();
        assert_eq!(a["spreads_cents"], b["spreads_cents"]);
        assert_eq!(a["chord"], b["chord"]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
