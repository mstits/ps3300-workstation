//! Times the voiced fit on the inputs a Python reference run saved, and compares the two.
//!
//!     cargo run --release -p ps3300-plan --example fit_timing -- DUMP.npz
//!
//! DUMP.npz holds a clip's harmonics, pitch, formant starts and voiced stretches, what the Python
//! package's whole-stretch fit came to from each start, and what its one-frame fit came to. All
//! output goes to stderr.

use std::time::Instant;

use ps3300_plan::laws::Laws;
use ps3300_plan::npy::Npz;
use ps3300_plan::table::Table;
use ps3300_plan::voiced::{self, Anchor, CONTROLS, Settings};

fn table(archive: &Npz, name: &str) -> Table {
    let array = archive.get(name).unwrap_or_else(|error| panic!("{error}"));
    let cols = array.shape.get(1).copied().unwrap_or(1);
    Table::from_data(cols, array.data.clone())
}

fn median(values: &mut [f64]) -> f64 {
    values.sort_by(f64::total_cmp);
    values[values.len() / 2]
}

fn main() {
    let path = std::env::args().nth(1).expect("the dump to read");
    let bytes = std::fs::read(&path).expect("a readable dump");
    let archive = Npz::parse(&bytes).expect("an archive numpy.savez wrote");
    let laws = Laws::measured();
    let cfg = Settings::default();
    let harmonics = table(&archive, "harmonics");
    let formants = table(&archive, "formants");
    let f0 = archive.get("f0").expect("f0").data.clone();
    let runs = table(&archive, "runs");

    eprintln!("whole stretch, four starts each");
    for r in 0..runs.rows() {
        let (a, b) = (runs.row(r)[0] as usize, runs.row(r)[1] as usize);
        let began = Instant::now();
        let fit = voiced::fit_run(laws, &harmonics.slice(a, b), &f0[a..b], &formants.slice(a, b), &cfg, &mut |_| Ok(()));
        let fit = fit.expect("nobody stops it");
        let seconds = began.elapsed().as_secs_f64();
        let python = table(&archive, &format!("run{r}_starts"));
        let python_costs = python.column(0);
        let python_best = python_costs.iter().copied().fold(f64::INFINITY, f64::min);
        let best = fit.costs.iter().copied().fold(f64::INFINITY, f64::min);
        eprintln!(
            "  stretch {r}: frames {a}..{b}, {:.1} ms, {} trial points, {} calls",
            seconds * 1e3,
            fit.work.nfev,
            fit.work.calls
        );
        eprintln!("    costs here   {:?}", fit.costs.iter().map(|c| (c * 1e3).round() / 1e3).collect::<Vec<_>>());
        eprintln!("    costs Python {:?}", python_costs.iter().map(|c| (c * 1e3).round() / 1e3).collect::<Vec<_>>());
        eprintln!("    best cost here {best:.4}, Python {python_best:.4}, ratio {:.4}", best / python_best);
    }

    for (label, cold_later) in [("as the reference: four cold starts and the frame before", 4), ("the frame before only", 0)] {
        let python_controls = table(&archive, "causal_controls");
        let python_cost = archive.get("causal_cost").expect("causal_cost").data.clone();
        let python_seconds = archive.get("causal_seconds").expect("causal_seconds").data.clone();
        let mut seconds = Vec::new();
        let mut python_time = Vec::new();
        let (mut nfev, mut calls, mut solves) = (0, 0, 0);
        let (mut cost_sum, mut python_cost_sum, mut error_sum) = (0.0, 0.0, 0.0);
        let mut control_gaps = [0.0_f64; CONTROLS];
        let mut warm = 0;
        for r in 0..runs.rows() {
            let (a, b) = (runs.row(r)[0] as usize, runs.row(r)[1] as usize);
            let mut anchor: Option<Anchor> = None;
            let mut top = -1e9_f64;
            let mut loud_before = 1.0_f64;
            for i in a..b {
                let level = voiced::frame_peak(harmonics.row(i), f0[i]);
                top = top.max(level);
                let loud = ((level - (top - 30.0)) / 30.0).clamp(0.25, 1.0);
                if let Some(anchor) = anchor.as_mut() {
                    anchor.band_cost = cfg.mu_band * (loud_before * loud).sqrt();
                    anchor.corner_cost = cfg.mu_corner;
                }
                loud_before = loud;
                let track = [formants.row(i)[0], formants.row(i)[1], formants.row(i)[2]];
                let cold = if anchor.is_some() { cold_later } else { 4 };
                let began = Instant::now();
                let fit = voiced::fit_frame(laws, harmonics.row(i), f0[i], track, anchor.as_ref(), cold, &cfg);
                seconds.push(began.elapsed().as_secs_f64());
                python_time.push(python_seconds[i]);
                nfev += fit.work.nfev;
                calls += fit.work.calls;
                solves += fit.work.solves;
                cost_sum += fit.cost;
                python_cost_sum += python_cost[i];
                error_sum += fit.error_db;
                warm += usize::from(fit.from_anchor);
                for ((gap, here), python) in control_gaps.iter_mut().zip(&fit.controls).zip(python_controls.row(i)) {
                    *gap = gap.max((here - python).abs());
                }
                anchor = Some(Anchor { controls: fit.controls, band_cost: 0.0, corner_cost: 0.0 });
            }
        }
        let frames = seconds.len();
        let mean = seconds.iter().sum::<f64>() / frames as f64;
        let worst = seconds.iter().copied().fold(0.0, f64::max);
        let python_mean = python_time.iter().sum::<f64>() / frames as f64;
        eprintln!("one frame at a time, {label}");
        eprintln!(
            "  {frames} frames: mean {:.3} ms, median {:.3} ms, max {:.3} ms a frame (Python mean {:.1} ms)",
            mean * 1e3,
            median(&mut seconds) * 1e3,
            worst * 1e3,
            python_mean * 1e3
        );
        eprintln!(
            "  a frame: {:.1} solves, {:.0} trial points, {:.0} residual calls; {warm} frames kept the solve from the frame before",
            solves as f64 / frames as f64,
            nfev as f64 / frames as f64,
            calls as f64 / frames as f64
        );
        eprintln!(
            "  summed cost {cost_sum:.3} against Python {python_cost_sum:.3} (ratio {:.4}); mean error {:.3} dB",
            cost_sum / python_cost_sum,
            error_sum / frames as f64
        );
        eprintln!("  largest gap to Python per control {:?}", control_gaps.map(|gap| (gap * 1e4).round() / 1e4));
    }
}
