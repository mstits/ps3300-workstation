//! Isolate one RIGHT resonator in the Quick speech replay. No ports or audio devices.
use super::*;

fn quick_spec(balance: bool) -> Value {
    let mut spec: Value = serde_json::from_str(include_str!("../../../../../scripts/measure/probes/quick-speech.json")).unwrap();
    if balance {
        let rule = spec["rules"].as_array_mut().unwrap().iter_mut().find(|r| r["id"] == "p3_hiss_3").unwrap();
        assert_eq!(rule["target"], json!({"field":"reso_3","panels":[3]}));
        let to = [4300., 7300.].map(|hz| curves::RESO[2].inverse(hz).knob as f32);
        assert_eq!(to, [0.833_778_6, 0.939_458_8]);
        rule["input"] = json!("voice_hf_balance_db");
        rule["map"] = json!({"kind":"linear","from":[-6,18],"to":to});
    }
    spec
}

fn quick(balance: bool) -> Runner {
    Runner::new(Policy::from_json(&quick_spec(balance)).unwrap())
}

#[test]
fn hf_balance_is_discoverable_for_replays() {
    let schema = Ps3300McpServer::full_input_schema("replay_voice").unwrap();
    assert!(serde_json::to_string(&*schema).unwrap().contains("\"voice_hf_balance_db\""));
}

#[test]
fn live_balance_drives_only_right_resonator_three_and_holds_under_the_gate() {
    for rate in [16000, 44100, 48000, 192000] {
        let reader = LiveVoice::new(rate, -54.);
        let mut runners = [quick(false), quick(true)];
        let mut patches = [HardwarePatch::default(), HardwarePatch::default()];
        let mut positions = Vec::new();
        for (k, (ratio, gain)) in [(0.5, 0.05), (2., 0.02), (2., 0.05), (0.5, 1e-6), (0.5, 0.05)].into_iter().enumerate() {
            let samples: Vec<_> = (0..rate / 8).map(|n| {
                let t = std::f32::consts::TAU * n as f32 / rate as f32;
                gain * ((3700. * t).sin() + ratio * (6900. * t).sin())
            }).collect();
            let (f, bands) = reader.read_with_bands(&samples, runners[0].policy().voice_bands());
            let mut inputs = PolicyInputs { time_s: (k + 1) as f64 * 0.08, ..Default::default() };
            voice_inputs(&f, bands, &mut inputs);
            if gain < 0.001 {
                assert_eq!(inputs.hf_balance_db, None);
            } else {
                assert!((inputs.hf_balance_db.unwrap() - 20. * ratio.log10()).abs() < 0.05);
            }
            let other = [0, 1].map(|i| {
                let writes = runners[i].tick(inputs.time_s, &inputs, &patches[i]);
                for w in &writes {
                    patches[i].set(w.target, w.cc, w.value);
                }
                writes.into_iter().filter(|w| w.target != CcTarget::Panel(2) || w.cc != panel::RESO_3).collect::<Vec<_>>()
            });
            assert_eq!(other[0], other[1]);
            assert_eq!(runners[0].take_notes(), runners[1].take_notes());
            positions.push(patches[1].get(CcTarget::Panel(2), panel::RESO_3));
        }
        assert_eq!(positions, [106, 113, 113, 113, 106], "{rate}");
    }
}

/// Keep a steady +6 dB balance until we see both the mapped CC and the
/// five key presses on the fake port. Cancel on that evidence, not a timer.
#[tokio::test(flavor = "multi_thread")]
async fn cancelling_the_balance_replay_releases_the_cluster_and_restores_right() {
    let r = rig_with("right-balance", Some(vowel_fixture()), |c| c.pot_law = ps3300_core::pot_law::InUse::CURVE);
    let dir = r.dir.join("recordings");
    std::fs::create_dir_all(&dir).unwrap();
    let s = r.server.clone().with_capture_jail(SaveJail::new("capture_last", Some(dir.clone()), vec![]).require_extension("wav"));
    let mic = s.hub().input(Role::Mic).unwrap();
    let before = start_patch(&s);
    let original = before.get(CcTarget::Panel(2), panel::RESO_3);
    let cycle: Vec<_> = (0..480).map(|n| {
        let t = std::f32::consts::TAU * n as f32 / 48_000.;
        0.04 * ((3700. * t).sin() + 2. * (6900. * t).sin())
    }).collect();
    write_replay_fixture(&dir.join("balance.wav"), &cycle.repeat(1000), 48_000);
    let started = Instant::now();
    let ask = json!({"file":"balance.wav", "policy":quick_spec(true)});
    let v = body(&s.replay_voice(replay(ask)).await.unwrap());
    let id = v["job_id"].as_str().unwrap();
    let keys = [84, 86, 89, 91, 94];
    let right = || ccs_after(&r.fake, started).into_iter().rev()
        .find(|&(_, ch, cc, _)| ch == 2 && cc == panel::RESO_3).map(|(_, _, _, value)| value);
    let mut poll = tokio::time::interval(Duration::from_millis(5));
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            poll.tick().await;
            let notes = notes_after(&r.fake, started);
            // The fractional target is 112.61. The two-step hysteresis
            // applies before rounding, so different read phases can hold 111.
            if matches!(right(), Some(111..=114)) && keys.iter().all(|&key| notes.contains(&(0x92, key, 44))) {
                break;
            }
        }
    }).await.expect("the RIGHT resonator and five held keys never reached the port");
    s.jobs().cancel(id);
    s.engine().stop_and_panic();
    let job = ended(&s, id).await;
    assert_eq!(job["state"], "cancelled");
    assert!(mic_is(&s, &mic));
    assert!(moved_from(&s, &before).is_empty());
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            poll.tick().await;
            let notes = notes_after(&r.fake, started);
            if right() == Some(original) && keys.iter().all(|&key| notes.contains(&(0x82, key, 0))) {
                break;
            }
        }
    }).await.expect("the port never received the original RIGHT CC53 and all five releases");
}

/// The archive has no audio here. Columns 2 to 4 are the centroid and the
/// two independent band levels. Columns 5 and 6 are held CC53 after dispatch.
#[test]
#[ignore = "requires the private mixer75 analysis tables"]
fn match_archived_right_balance() {
    let dir = PathBuf::from(std::env::var_os("PS3300_MIXER75").unwrap());
    let mut total = 0;
    let mut changed = [0; 2];
    for speaker in ["M03", "F06", "F08", "F09", "M06", "M07", "M08", "M09", "M10", "M11"] {
        for phase in 0..10 {
            let name = match (speaker, phase) {
                // The earlier balance*.tsv files dropped readings without pitch.
                ("M03", _) => format!("independent{phase}.tsv"),
                (_, 5) => format!("full-{speaker}.tsv"),
                _ => format!("extra-{phase}-{speaker}.tsv"),
            };
            let mut runners = [quick(false), quick(true)];
            let mut patches = [HardwarePatch::default(), HardwarePatch::default()];
            let rows = std::fs::read_to_string(dir.join(&name)).unwrap();
            for (k, row) in rows.lines().enumerate() {
                let columns: Vec<f32> = row.split_whitespace().map(|x| x.parse().unwrap()).collect();
                assert_eq!(columns.len(), 11);
                assert_eq!(columns[0] as usize, phase);
                assert_eq!(columns[1] as usize, phase + 10 * k);
                let (hz, lo, hi) = (columns[2], columns[3], columns[4]);
                let frame = LiveVoiceFrame {
                    hf_centroid_hz: (hz > 0.).then_some(hz),
                    hf_balance_db: (hz > 0. && lo > -100. && hi > -100.).then_some(hi - lo),
                    ..Default::default()
                };
                let mut inputs = PolicyInputs { time_s: (k + 1) as f64 / 100., ..Default::default() };
                voice_inputs(&frame, Vec::new(), &mut inputs);
                for i in 0..2 {
                    let patch = &mut patches[i];
                    let before = changed[i];
                    for w in runners[i].tick(inputs.time_s, &inputs, patch) {
                        patch.set(w.target, w.cc, w.value);
                        if w.target == CcTarget::Panel(2) && w.cc == panel::RESO_3 {
                            changed[i] += 1;
                        }
                    }
                    let command = patch.get(CcTarget::Panel(2), panel::RESO_3);
                    assert_eq!(changed[i] - before, columns[8 + i] as usize, "CC53 count in {name}, row {k}");
                    assert_eq!(command, columns[5 + i] as u8, "{name} row {k}, candidate {i}");
                }
                total += 1;
            }
        }
    }
    assert_eq!(total, 98600);
    assert_eq!(changed, [19973, 11593]);
    eprintln!("{total} paired reads, Quick and balance CC53 writes {changed:?}");
}
