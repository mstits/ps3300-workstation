"""Offline tests of the four-take decision, including misleading improvements."""
import unittest
from dataclasses import replace

from wake_probe import compare_report


class TrialTest(unittest.TestCase):
    def test_reject_partial_or_stale_controller_despite_zero_skips_and_complete_saved_file(self):
        from word_check import check_replay_coverage
        clean = dict(source_samples=48000, sample_rate=48000, source_windows=100,
                     covered_samples=48000, uncovered_samples=0, repeated_windows=0,
                     unavailable_windows=0)
        def check(**changes):
            run = dict(skipped_reads=0, read_timing=dict(replay_coverage=dict(clean, **changes)))
            check_replay_coverage(run, 48000, 48000)
        check()
        level = dict(window_samples=960, uncovered_samples=0)
        spectrum = dict(window_samples=1024, uncovered_samples=0)
        check(level=level, spectrum=spectrum)
        for key in ("level", "spectrum"):
            for value in (dict(level, uncovered_samples=2), None, {}, dict(level, window_samples=0)):
                evidence = dict(level=level, spectrum=spectrum)
                evidence[key] = value
                with self.subTest(key=key, value=value), self.assertRaisesRegex(ValueError, key):
                    check(**evidence)
        for difference in [dict(covered_samples=47999, uncovered_samples=1),
                           dict(repeated_windows=1), dict(unavailable_windows=1),
                           dict(sample_rate=44100), dict(source_samples=47000),
                           dict(source_windows=0), dict(uncovered_samples=None)]:
            with self.subTest(difference=difference), self.assertRaises(ValueError):
                check(**difference)
        # Historical files stay readable without claiming the new evidence.
        check_replay_coverage(dict(read_timing={}), 48000, 48000)

    def test_probe_counts_delays_on_either_side_of_an_on_time_sleep(self):
        from unittest.mock import patch
        import wake_probe

        stamp = dict(entered_us=5000, due_us=15000, returned_us=21000, uncertainty_us=3)
        status = dict(tick_lateness=dict(last_late_wait=dict(timer=dict(host_wait=stamp))))
        for before, after in ((6000, 0), (0, 6000)):
            # Python can be preempted between either clock read and sleep.
            with self.subTest(before=before), patch.object(wake_probe, "time") as clock, \
                    patch.object(wake_probe.sys, "platform", "darwin"):
                ticks = iter([0, 12000])

                def sleep(seconds):
                    nonlocal ticks
                    start_us = 12000 + before
                    returned_us = start_us + round(seconds * 1_000_000)
                    ticks = iter([returned_us + after, 1_000_000])

                clock.clock_gettime_ns.side_effect = lambda _: next(ticks) * 1000
                clock.sleep.side_effect = sleep
                probe = wake_probe.sample(1)
                clock.sleep.assert_called_once_with(0.003)
                self.assertEqual(probe["waits"], [[12000, 15000, 21000]])
                # Old files have no annotations. The comparison still needs them.
                legacy = dict(clock=probe["clock"], waits=probe["waits"])
                row, = wake_probe.compare_report(status, legacy)
                self.assertEqual((row["outcome"], row["probe_late_us"]), ("coincident_returns", 6000))
                for record in (probe, row):
                    self.assertIn("before sleep or after return", record.get("probe_scope", ""))
                    self.assertIn("clock alignment", record.get("uncertainty_scope", ""))
                    self.assertIn("truncation", record.get("uncertainty_scope", ""))

    def test_probe_help_explains_the_clock_limits(self):
        from contextlib import redirect_stdout
        from io import StringIO
        from unittest.mock import patch
        import wake_probe
        for command in ([], ["sample"], ["compare"]):
            args = ["wake_probe.py", *command, "--help"]
            with self.subTest(args=args), patch.object(wake_probe.sys, "argv", args), \
                    redirect_stdout(StringIO()) as output:
                with self.assertRaises(SystemExit) as exit_code:
                    wake_probe.main()
                self.assertEqual(exit_code.exception.code, 0)
                help_text = " ".join(output.getvalue().split())
                self.assertIn("before sleep or after return", help_text)
                self.assertIn("clock alignment", help_text)
                self.assertIn("truncation", help_text)

    def test_independent_wake_needs_overlapping_lateness_and_close_returns(self):
        from wake_probe import compare_wait, probe_rows
        wait = dict(entered_us=5000, due_us=15000, returned_us=21000, uncertainty_us=3)
        def compare(*rows, **changes):
            return compare_wait(dict(wait, **changes), probe_rows(dict(clock="CLOCK_UPTIME_RAW", waits=rows)))
        together = compare([12000, 15000, 21150])
        self.assertEqual(together["outcome"], "coincident_returns")
        self.assertEqual(together["return_gap_us"], 150)
        self.assertEqual(together["overlap_us"], 6000)
        self.assertEqual(compare([12000, 15000, 15003], [15005, 18005, 18030],
                                 [18040, 21040, 21080])["outcome"], "probe_ran_during_delay")
        self.assertEqual(compare([17900, 20900, 21150])["outcome"], "inconclusive")
        self.assertEqual(compare([12000, 15000, 21150], entered_us=15100)["outcome"], "entered_after_deadline")
        self.assertEqual(compare([12000, 15000, 21499])["outcome"], "inconclusive")
        self.assertEqual(compare([12000, 15000, 21150], uncertainty_us=201)["outcome"], "uncertain_clock")
        self.assertEqual(compare([22000, 25000, 25230])["outcome"], "outside_probe")
        self.assertEqual(compare([12000, 15000, 21150], returned_us=15400)["outcome"], "inconclusive")
        with self.assertRaises(ValueError):
            probe_rows(dict(clock="wall", waits=[[0, 3000, 3100]]))
        with self.assertRaises(ValueError):
            probe_rows(dict(clock="CLOCK_UPTIME_RAW", waits=[[0, 3000, 3800], [3600, 6600, 6800]]))

    def test_coincident_returns_can_differ_after_wait_preparation(self):
        from wake_probe import compare_report
        # The two cases seen on the synth share all three stamps. A nominal 10 ms
        # request calculated at 0 or a 4 ms request calculated at entry.
        stamp = dict(entered_us=6000, due_us=10000, returned_us=16000, uncertainty_us=1)
        probe = dict(clock="CLOCK_UPTIME_RAW", waits=[[7000, 10000, 16100]])
        for delay, excess in ((6000, 0), (0, 6000)):
            timer = dict(host_wait=dict(stamp, arm_delay_us=delay))
            midi = dict(tick_lateness=dict(last_late_wait=dict(timer=timer)))
            skip = dict(read=3, work_us=18, wake_delay_us=6300, previous_wait=timer)
            policy = dict(read_timing=dict(last_skip=skip))
            for report in (midi, policy):
                with self.subTest(delay=delay, path=next(iter(report))):
                    row, = compare_report(report, probe)
                    self.assertEqual((row["outcome"], row["overlap_us"], row["return_gap_us"]),
                                     ("coincident_returns", 6000, 100))
                    relative = row["relative_wait"]
                    self.assertEqual(relative["nominal_due_us"], 10000 + delay)
                    self.assertEqual((relative["excess_us"], relative["overlap_us"]), (excess, excess))
                    self.assertIn("kernel", relative["scope"])

    def test_a_refreshed_wait_discards_only_the_stale_request(self):
        from wake_probe import compare_wait
        rows = [[7000, 10000, 16100]]
        stamp = dict(entered_us=7000, due_us=10000, returned_us=16000, uncertainty_us=1)
        old = compare_wait(dict(stamp, arm_delay_us=6000), rows)
        self.assertEqual(old["relative_wait"]["excess_us"], 0)
        for delay in (1000, 6000):
            new = compare_wait(dict(stamp, arm_delay_us=0, refreshed_after_us=delay), rows)
            self.assertEqual(new["relative_wait"]["excess_us"], 6000)
        for bad in (True, -1, 999, 7002, 1234.5, "6000", None):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                compare_wait(dict(stamp, arm_delay_us=0, refreshed_after_us=bad), rows)
        for wrong in (dict(arm_delay_us=1), {}, dict(entered_us=10001, arm_delay_us=0),
                      dict(returned_us=10999, arm_delay_us=0)):
            with self.subTest(wrong=wrong), self.assertRaises(ValueError):
                compare_wait(dict(stamp, refreshed_after_us=6000, **wrong), rows)

    def test_relative_wait_uses_the_same_probe_interval_and_requires_a_measured_delay(self):
        from wake_probe import compare_wait
        stamp = dict(entered_us=6000, due_us=10000, returned_us=16000, uncertainty_us=1)
        # The observer was late only from 12 to 15.8 ms. Subtracting the
        # arm delay directly from the original overlap would lose 1.5 ms.
        rows = [[9000, 12000, 15800]]
        for old in (None, stamp, dict(stamp, arm_delay_us=None)):
            self.assertNotIn("relative_wait", compare_wait(old, rows))
        for bad in (True, -1, 1.5, "0"):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                compare_wait(dict(stamp, arm_delay_us=bad), rows)
        for delay, overlap in ((1500, 3800), (3500, 2300), (5900, 0)):
            result = compare_wait(dict(stamp, arm_delay_us=delay), rows)
            self.assertEqual(result["overlap_us"], 3800)
            self.assertEqual(result["relative_wait"]["overlap_us"], overlap)

    def test_comparison_keeps_midi_and_policy_separate_and_old_runs_unknown(self):
        from wake_probe import compare_report
        clock = dict(entered_us=5000, due_us=15000, returned_us=21000, uncertainty_us=3)
        timer = dict(host_wait=clock)
        probe = dict(clock="CLOCK_UPTIME_RAW", waits=[[12000, 15000, 21150]])
        gap = dict(read=7, work_us=5400, wake_delay_us=40, previous_wait=None)
        later = dict(read=8, work_us=20, wake_delay_us=6000, previous_wait=timer)
        report = dict(job=dict(result=dict(content=dict(read_timing=dict(
            first_skips=[gap, later], last_skip=later)))))
        first, second = compare_report(report, probe)
        self.assertEqual((first["read"], first["work_us"], first["outcome"]), (7, 5400, "no_wait_stamp"))
        self.assertEqual((second["read"], second["outcome"]), (8, "coincident_returns"))
        for row in (first, second):
            self.assertNotIn("previous_work", row)
            self.assertNotIn("previous_work_scope", row)
        status = dict(tick_lateness=dict(last_late_wait=dict(timer=timer, after_return_ms=1.5)))
        only, = compare_report(status, probe)
        self.assertEqual((only["path"], only["after_return_ms"]), ("midi", 1.5))
        self.assertEqual(compare_report(dict(tick_lateness=dict(last_late_wait=None)), probe), [])

    def test_skip_keeps_source_overlap_and_tail_requests_visible(self):
        from wake_probe import compare_report
        probe = dict(clock="CLOCK_UPTIME_RAW", waits=[[12000, 15000, 15001]])
        tail = dict(sample=119, source_samples=100, sample_rate=48000, window_samples=20,
                    source_in_window=0, region="padded_tail", note_events=0, cc_changes=0)
        following = dict(tail, sample=130)

        def report(first=tail, second=following):
            phase = dict(replay_window=first)
            if second is not None:
                phase["following_window"] = second
            skip = dict(read=8, places=1, work_us=35, wake_delay_us=5700, phase=phase)
            row, = compare_report(dict(read_timing=dict(first_skips=[skip], last_skip=skip)), probe)
            return row

        self.assertTrue(report()["idle_tail_bracket"])
        self.assertFalse(report(second=None)["idle_tail_bracket"])
        self.assertFalse(report(dict(tail, note_events=1))["idle_tail_bracket"])
        self.assertFalse(report(second=dict(following, cc_changes=1))["idle_tail_bracket"])
        overlap = dict(tail, sample=118, region="window_overlap", source_in_window=1)
        self.assertEqual(report(overlap)["replay_regions"], ["window_overlap", "padded_tail"])
        self.assertFalse(report(overlap)["idle_tail_bracket"])
        self.assertFalse(report(dict(tail, region="unavailable", source_in_window=None))["idle_tail_bracket"])
        for bad in (dict(tail, sample=118), dict(tail, note_events=False), dict(tail, source_in_window=False),
                    dict(tail, sample=131), dict(tail, sample_rate=44100), dict(tail, region="source")):
            with self.assertRaisesRegex(ValueError, "replay window"):
                report(bad)

    def test_skip_windows_match_replay_source_and_retained_requests(self):
        probe = dict(clock="CLOCK_UPTIME_RAW", waits=[[12000, 15000, 15001]])
        source = dict(source_samples=100, sample_rate=48000)
        tail = dict(source, sample=119, window_samples=20, source_in_window=0,
                    region="padded_tail", note_events=0, cc_changes=0)
        phase = dict(replay_window=tail, following_window=dict(tail, sample=130))
        skip = dict(read=8, places=2, work_us=35, wake_delay_us=5700, phase=phase,
                    previous_wait=None, after_write_us=0)
        timing = dict(last_skip=skip, replay_coverage=source)

        def check(trace=None, coverage=source):
            row, = compare_report(dict(read_timing=dict(timing, replay_coverage=coverage),
                                       note_trace=trace), probe)
            return row["idle_tail_bracket"]

        self.assertTrue(check())
        for bad in (dict(source, sample_rate=44100), dict(source, source_samples=140)):
            with self.assertRaisesRegex(ValueError, "replay window"):
                check(coverage=bad)
        # The second window belongs to the next read, even after two missed
        # places. The trace records requested notes, including releases.
        release = dict(read=9, previous_wait=None, due_us=40000, read_us=40000,
                       wake_delay_us=0, pitch_batch=0, pitch_work_us=0, work_us=50,
                       after_write_us=0, skipped_at_wake=0, skipped_in_work=0,
                       notes=[dict(velocity=0, dispatch="unobserved")])
        sparse = dict(reads=[], other_note_reads=[release], dropped_other_notes=2)
        for trace in (dict(reads=[dict(read=8, notes=[{}])]), sparse,
                      dict(start_decisions=[dict(read=9)], dropped_notes=1)):
            with self.assertRaisesRegex(ValueError, "replay window"):
                check(trace)
        self.assertTrue(check(dict(reads=[dict(read=10, notes=[{}])])))
        self.assertTrue(check(dict(dropped_notes=5, reads=[])))
        phase["following_window"]["note_events"] = 3
        self.assertFalse(check(sparse))

    def test_previous_work_keeps_overhang_separate_from_a_late_wait(self):
        from wake_probe import compare_report
        probe = dict(clock="CLOCK_UPTIME_RAW", waits=[[12000, 15000, 21150]])
        wait = dict(host_wait=dict(entered_us=5000, due_us=15000, returned_us=21069, uncertainty_us=3))
        previous = dict(due_gap_us=10000, start_delay_us=2000, work_us=13900, after_write_us=167,
                        write_overhang_us=5900, overhang_us=6067)
        busy = dict(read=1771, work_us=1139, wake_delay_us=2, previous_wait=None, previous_work=previous)
        free = dict(previous, work_us=1900, write_overhang_us=0, overhang_us=0)
        late = dict(busy, read=2000, previous_wait=wait, previous_work=free, wake_delay_us=6069)
        first, last = compare_report(dict(read_timing=dict(first_skips=[busy], last_skip=late)), probe)
        self.assertEqual(first["previous_work"], previous)
        self.assertEqual(last["previous_work"], free)
        self.assertEqual((first["work_us"], first["wake_delay_us"], first["outcome"]), (1139, 2, "no_wait_stamp"))
        self.assertEqual((last["wake_delay_us"], last["outcome"]), (6069, "coincident_returns"))
        self.assertIn("preemption", first["previous_work_scope"])
        self.assertIn("audio onset", last["previous_work_scope"])

    def test_previous_work_rejects_incomplete_or_impossible_policy_evidence(self):
        from wake_probe import compare_report
        probe = dict(clock="CLOCK_UPTIME_RAW", waits=[[12000, 15000, 21150]])
        previous = dict(due_gap_us=40000, start_delay_us=0, work_us=1000, after_write_us=44000,
                        write_overhang_us=0, overhang_us=5000)
        event = dict(read=2, work_us=1000, wake_delay_us=1000, previous_work=previous)
        for bad in (None, {}, dict(previous, work_us=False), dict(previous, due_gap_us=-1),
                    dict(previous, write_overhang_us=5001)):
            with self.subTest(bad=bad), self.assertRaisesRegex(ValueError, "previous_work"):
                compare_report(dict(read_timing=dict(last_skip=dict(event, previous_work=bad))), probe)
        with self.assertRaisesRegex(ValueError, "previous_work"):
            compare_report(dict(read_timing=dict(last_skip=dict(event, read=1))), probe)

    def test_previous_work_overhangs_share_the_same_write_instant(self):
        from wake_probe import previous_work_fields
        timing = dict(due_gap_us=10000, start_delay_us=2000, work_us=14000,
                      after_write_us=0, write_overhang_us=5999, overhang_us=6000)
        event = dict(read=2, previous_work=timing)
        self.assertEqual(previous_work_fields(event)["previous_work"], timing)
        for invalid in (dict(timing, overhang_us=6002),
                        dict(timing, after_write_us=2, write_overhang_us=6001, overhang_us=6002)):
            with self.assertRaisesRegex(ValueError, "previous_work"):
                previous_work_fields(dict(event, previous_work=invalid))

    def test_previous_wait_has_only_three_fractional_intervals(self):
        from wake_probe import previous_work_fields
        timing = dict(due_gap_us=10000, start_delay_us=0, work_us=4000,
                      after_write_us=1000, write_overhang_us=0, overhang_us=0)
        phase = dict(first_target_from_due_us=12002, next_from_start_us=14000, proposed_lead_us=2000)
        event = dict(read=2, previous_work=timing, previous_wait={}, places=1, wake_delay_us=6000, phase=phase)
        self.assertEqual(previous_work_fields(event)["previous_work"], timing)
        phase["first_target_from_due_us"] += 1
        with self.assertRaisesRegex(ValueError, "previous_work"):
            previous_work_fields(event)
        phase.update(proposed_lead_us=7000, first_target_from_due_us=17002)
        with self.assertRaisesRegex(ValueError, "previous_work"):
            previous_work_fields(event)
        phase["first_target_from_due_us"] -= 1
        self.assertEqual(previous_work_fields(event)["previous_work"], timing)
        with self.assertRaisesRegex(ValueError, "previous_work"):
            previous_work_fields(dict(event, previous_work=dict(timing, due_gap_us=4999)))

    def test_previous_work_advances_an_exact_tick_and_excludes_a_wait(self):
        from wake_probe import compare_report
        probe = dict(clock="CLOCK_UPTIME_RAW", waits=[[12000, 15000, 21150]])
        previous = dict(due_gap_us=10000, start_delay_us=0, work_us=19999, after_write_us=0,
                        write_overhang_us=9999, overhang_us=9999)
        event = dict(read=2, work_us=1000, wake_delay_us=0, previous_wait=None)
        def report(prev, wait=None):
            skip = dict(event, previous_work=prev, previous_wait=wait)
            return compare_report(dict(read_timing=dict(last_skip=skip)), probe)[0]
        self.assertEqual(report(previous)["previous_work"], previous)
        with self.assertRaisesRegex(ValueError, "previous_work"):
            report(previous, dict(events=1))
        exact = dict(previous, work_us=20000, write_overhang_us=10000, overhang_us=10000)
        with self.assertRaisesRegex(ValueError, "previous_work"):
            report(exact)
        advanced = dict(exact, due_gap_us=20000, write_overhang_us=0, overhang_us=0)
        self.assertEqual(report(advanced)["previous_work"], advanced)
        with self.assertRaisesRegex(ValueError, "previous_work"):
            report(dict(advanced, work_us=23000))

    def test_latest_wake_keeps_skipped_places_and_all_matching_contexts(self):
        from wake_probe import compare_report
        probe = dict(clock="CLOCK_UPTIME_RAW", waits=[[12000, 15000, 31150]])
        stamp = dict(entered_us=5000, due_us=15000, returned_us=31000, uncertainty_us=3)
        wait = dict(timer=dict(host_wait=stamp), after_return_ms=1.5, audition=True)
        skip = dict(wait=wait, places=1, before_wait=0, in_playback=True)
        late = dict(last_late_wait=wait, last_skip=skip, last_playback_skip=dict(skip, age_ms=23),
                    last_audition_skip=dict(skip, wait=dict(wait, requested_ms=10)))
        row, = compare_report(dict(tick_lateness=late), probe)
        self.assertEqual((row["path"], row["places"], row["after_return_ms"]), ("midi_skip", 1, 1.5))
        self.assertEqual((row["in_playback"], row["audition"], row["before_wait"]), (True, True, 0))
        self.assertEqual(row["outcome"], "coincident_returns")
        self.assertCountEqual(row["sources"], late.keys())

    def test_idle_skip_does_not_hide_playback_or_audition(self):
        from wake_probe import compare_report
        probe = dict(clock="CLOCK_UPTIME_RAW", waits=[[12000, 15000, 31150]])
        def skip(start, places):
            stamp = dict(entered_us=start, due_us=start + 10000,
                         returned_us=start + 10000 + places * 10000, uncertainty_us=3)
            return dict(wait=dict(timer=dict(host_wait=stamp)), places=places)
        late = dict(last_skip=skip(105000, 1), last_playback_skip=skip(5000, 2),
                    last_audition_skip=skip(45000, 3))
        rows = compare_report(dict(tick_lateness=late), probe)
        self.assertEqual(len(rows), 3)
        self.assertEqual({r["sources"][0]: r["places"] for r in rows},
                         {"last_skip": 1, "last_playback_skip": 2, "last_audition_skip": 3})

    def test_duplicate_skip_positions_cannot_hide_different_host_waits(self):
        from wake_probe import compare_report
        probe = dict(clock="CLOCK_UPTIME_RAW", waits=[[7000, 10000, 16100]])
        stamp = dict(entered_us=7000, due_us=10000, returned_us=16000,
                     uncertainty_us=1, arm_delay_us=0, refreshed_after_us=1000)

        def compare(first, second, through=4):
            def skip(value):
                return dict(places=1, wait=dict(timer=dict(host_wait=value)))
            late = dict(last_skip=dict(skip(first), age_ms=10), ticks_skipped=4,
                        recent_skips=[dict(skip(second), through=through, age_ms=11)])
            return compare_report(dict(tick_lateness=late), probe)

        for other in (dict(stamp, refreshed_after_us=999), dict(stamp, refreshed_after_us=2000),
                      dict(stamp, entered_us=7001), dict(stamp, arm_delay_us=False)):
            for pair in ((stamp, other), (other, stamp)):
                with self.subTest(pair=pair), self.assertRaises(ValueError):
                    compare(*pair)
        with self.assertRaisesRegex(ValueError, "Conflicting MIDI skip positions"):
            compare(stamp, stamp, through=3)
        for pair in ((stamp, stamp), (stamp, None), (None, stamp)):
            row, = compare(*pair)
            self.assertEqual(row["host_wait"], stamp)
            self.assertEqual(row["outcome"], "coincident_returns")
            self.assertEqual(row["sources"], ["last_skip", "recent_skips"])

    def test_recent_skips_keep_a_timer_before_two_identical_immediate_waits(self):
        from wake_probe import compare_report
        probe = dict(clock="CLOCK_UPTIME_RAW", waits=[[12000, 15000, 31150]])
        stamp = dict(entered_us=5000, due_us=15000, returned_us=31000, uncertainty_us=3)
        first = dict(places=1, wait=dict(timer=dict(host_wait=stamp)))
        immediate = dict(places=1, before_wait=1, wait=dict(requested_ms=0, timer=None))
        recent = [dict(first, through=1), dict(immediate, through=2), dict(immediate, through=3)]
        timing = dict(last_skip=immediate, ticks_skipped=3, last_playback_skip=first, recent_skips=recent)
        rows = compare_report(dict(tick_lateness=timing), probe)
        self.assertEqual(len(rows), 3)
        by_count = {r["through"]: r for r in rows}
        self.assertEqual(by_count[1]["outcome"], "coincident_returns")
        self.assertEqual(by_count[2]["outcome"], "no_wait_stamp")
        self.assertEqual(by_count[3]["sources"], ["last_skip", "recent_skips"])

    def test_equal_waits_without_host_stamps_stay_separate(self):
        from wake_probe import compare_report
        probe = dict(clock="CLOCK_UPTIME_RAW", waits=[[12000, 15000, 21150]])
        wait = dict(timer=None, after_return_ms=0.5)
        late = dict(last_late_wait=wait, last_skip=dict(wait=wait, places=2))
        rows = compare_report(dict(tick_lateness=late), probe)
        self.assertEqual([r["outcome"] for r in rows], ["no_wait_stamp", "no_wait_stamp"])

    def test_wake_comparison_reads_raw_mcp_text_for_status_and_jobs(self):
        import json
        from wake_probe import compare_report
        probe = dict(clock="CLOCK_UPTIME_RAW", waits=[[12000, 15000, 21150]])
        status = dict(tick_lateness=dict(last_skip=dict(wait=None, places=1)))
        gap = dict(read=7, work_us=5400, wake_delay_us=40, previous_wait=None)
        job = dict(job=dict(result=dict(content=dict(read_timing=dict(last_skip=gap)))))
        for report in (status, job):
            raw = dict(result=dict(content=[dict(type="text", text=json.dumps(report))]))
            self.assertEqual(compare_report(raw, probe), compare_report(report, probe))

    def test_timing_diagnostic_distinguishes_a_level_hole_from_lost_pitch(self):
        from speech_trial import timing_report
        run, log = self.grid_fixture()
        timing = run["read_timing"]
        self.assertNotIn("analysis_coverage", timing_report(run, log))
        # 8112 -> 9120 samples. The newest 960 missed 48, the newest 1024 overlap.
        timing["replay_coverage"] = dict(sample_rate=48000, source_samples=9600,
            covered_samples=9600, uncovered_samples=0, first_uncovered_sample=None,
            level=dict(window_samples=960, uncovered_samples=48, first_uncovered_sample=8112),
            spectrum=dict(window_samples=1024, uncovered_samples=0, first_uncovered_sample=None))
        timing["pitch_grid"] = dict(observations=35, omitted=0, discontinuities=0)
        result = timing_report(run, log)["analysis_coverage"]
        self.assertEqual(result["level"], dict(uncovered_samples=48, first_uncovered_sample=8112))
        self.assertEqual(result["spectrum"]["uncovered_samples"], 0)
        self.assertEqual(result["full"]["uncovered_samples"], 0)
        self.assertEqual(result["pitch_grid"]["omitted"], 0)
        self.assertEqual(result["sample_rate"], 48000)
        level = timing["replay_coverage"]["level"]
        for width in (0, 1024, 2048):
            level["window_samples"] = width
            with self.assertRaises(ValueError):
                timing_report(run, log)
        del timing["pitch_grid"]
        del timing["replay_coverage"]["level"], timing["replay_coverage"]["spectrum"]
        legacy = timing_report(run, log)["analysis_coverage"]
        self.assertEqual(set(legacy), {"full", "sample_rate", "source_samples"})

    def test_replay_holes_are_independent_of_skips_and_cannot_contradict_the_source(self):
        from speech_trial import timing_report
        run, log = self.receipt_fixture()
        row = dict(source_samples=1200, sample_rate=48000, covered_samples=1198,
                   uncovered_samples=2, first_uncovered_sample=480)
        timing = run["read_timing"]
        timing["replay_coverage"] = row
        report = timing_report(run, log)
        self.assertEqual(report["events"], 0)
        self.assertEqual(report["analysis_coverage"]["full"]["uncovered_samples"], 2)
        for bad in (dict(uncovered_samples=1), dict(covered_samples=1198.0),
                    dict(first_uncovered_sample=True), dict(first_uncovered_sample=1199),
                    dict(first_uncovered_sample=None), dict(sample_rate=0), dict(spectrum=None),
                    dict(level=dict(uncovered_samples=0, first_uncovered_sample=None),
                         spectrum=dict(uncovered_samples=2, first_uncovered_sample=480))):
            timing["replay_coverage"] = dict(row, **bad)
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                timing_report(run, log)
        row.update(level=dict(window_samples=960, uncovered_samples=2, first_uncovered_sample=479),
                   spectrum=dict(window_samples=1024, uncovered_samples=2, first_uncovered_sample=480))
        timing["replay_coverage"] = row
        with self.assertRaises(ValueError):
            timing_report(run, log)
        row["level"]["first_uncovered_sample"] = 480
        for omitted in (False, 1):
            timing["pitch_grid"] = dict(omitted=omitted, observations=12, discontinuities=0)
            with self.assertRaises(ValueError):
                timing_report(run, log)
        timing["pitch_grid"].update(omitted=0, discontinuities=1)
        self.assertEqual(timing_report(run, log)["analysis_coverage"]["pitch_grid"]["omitted"], 0)

    def test_skip_after_last_start_keeps_last_sent_levels_and_later_releases_separate(self):
        from speech_trial import timing_report
        event = dict(read=1013, places=1, wake_delay_us=5208, work_us=54,
                     phase=dict(write_on_send_log_us=10103632, next_from_start_us=14797))
        run = dict(notes=dict(started=1), read_timing=dict(skip_events=1, first_skips=[event], last_skip=event),
                   note_trace=dict(dropped_starts=0, start_decisions=[
                       dict(panel="RIGHT", note=84, velocity=44, read=3)]))
        log = dict(format="ps3300 send log 2", demo=False, multi_channel=True,
                   messages_lost=dict(entries=0, exact=True), refused={}, no_port={},
                   window=dict(from_ms=0, to_ms=11000),
                   message_columns=["at_ms", "kind", "bytes", "outcome"],
                   messages=[[0, "note_on", "92 54 2C", "accepted"],
                             [8500, "cc", "B0 16 72", "accepted"],
                             [9000, "cc", "B0 17 00", "accepted"],
                             [9150, "cc", "B0 16 00", "accepted"],
                             [10980, "note_off", "82 54 00", "accepted"],
                             [10981, "cc", "B0 16 72", "accepted"]])
        row, = timing_report(run, log)["details"]
        self.assertEqual(row["offsets_us"], {})
        self.assertEqual(row["first_interval_us"], 4797)
        self.assertEqual(row["port_context"], dict(
            from_first_start_us=10103632, previous_us=-953632, following_us=876368,
            held=1, last_mixer_cc=[0, 0, None]))
        log["messages"].insert(1, [100, "cc", "B0 18 0E", "accepted"])
        row, = timing_report(run, log)["details"]
        self.assertEqual(row["port_context"]["last_mixer_cc"], [0, 0, 14])
        messages = log["messages"]
        swapped = messages[:3] + [messages[4], messages[3]] + messages[5:]
        with self.assertRaisesRegex(ValueError, "time order"):
            timing_report(run, dict(log, messages=swapped))
        del event["phase"]
        row, = timing_report(run, log)["details"]
        self.assertIsNone(row["port_context"])
        self.assertIsNone(row["first_interval_us"])

    @staticmethod
    def grid_fixture(times=()):
        # Due at 88 ms. Read from 94 to 94.5, then wait until 108.
        # The first nominal worker target after the read is 100 ms.
        phase = dict(write_on_send_log_us=94500, proposed_lead_us=2000, next_from_start_us=14000,
                     first_target_from_due_us=12000)
        event = dict(read=10, places=1, wake_delay_us=6000, work_us=500, phase=phase, previous_wait=dict(events=1))
        run = dict(notes=dict(started=1), read_timing=dict(skip_events=1, first_skips=[event], last_skip=event),
                   note_trace=dict(dropped_starts=0, start_decisions=[
                       dict(panel="RIGHT", note=84, velocity=44, read=1)]))
        rows = [(90, "note_on", "92 54 2C")]
        rows.extend((t/1000, "cc", f"B1 33 {i:02X}") for i, t in enumerate(times))
        rows.append((130, "note_off", "82 54 00"))
        log = dict(format="ps3300 send log 2", demo={}, multi_channel=True,
                   sent=dict(note_on=1, note_off=1), refused={}, no_port={},
                   messages_lost=dict(entries=0, exact=True), wakes_lost=dict(entries=0, exact=True),
                   window=dict(from_ms=0, to_ms=140),
                   clock=dict(anchors=[dict(log_ms=0, unix_ms=100000), dict(log_ms=140, unix_ms=100140)]),
                   message_columns=["number", "at_ms", "kind", "bytes", "length", "outcome"],
                   messages=[[i, t, kind, raw, 3, "accepted"] for i, (t, kind, raw) in enumerate(rows, 100)])
        if times:
            log["sent"]["cc"] = len(times)
        return run, log

    @classmethod
    def receipt_fixture(cls):
        run, log = cls.grid_fixture()
        run["read_timing"].update(first_skips=[], last_skip=None, skip_events=0, reads=20)
        trace = run["note_trace"]
        trace["start_decisions"][0].update(read=8, read_us=68300, sample=2880)
        # Both commands made their intended ticks. The first drain was
        # late, even though the enqueue stamp preceded the target.
        def row(read, target, velocity=None, enqueue=None, drain=None, sent=None, number=None):
            notes = [] if velocity is None else [
                dict(panel="RIGHT", channel=3, note=84, velocity=velocity, dispatch="accepted",
                     enqueue_us=enqueue, worker_grid_us=target, drain_us=drain,
                     sent_us=sent, send_time_us=12, message=number)]
            return dict(read=read, due_us=target-1800, read_us=target-1700, target_grid_us=target,
                        sample=2880+480*(read-8), skipped_at_wake=0, skipped_in_work=0,
                        write="accepted" if notes else "none", keys=[[], [], [] if velocity == 0 else [84]],
                        notes=notes)
        trace.update(dropped_reads=0, dropped_notes=0, from_ms=60, sample_rate=48000, window_ms=500,
                     timing="Monotonic offsets", reads=[
                         row(8, 70000, 44, 69000, 73100, 73200, 100),
                         row(9, 80000), row(10, 90000), row(11, 100000),
                         row(12, 110000, 0, 109000, 110020, 110040, 101)])
        log["message_columns"].append("took_ms")
        for m, t in zip(log["messages"], [90.0004, 126.841], strict=True):
            m[1] = t
            m.append(.013)
        return run, log

    def test_note_receipts_identify_where_a_deadline_was_spent(self):
        from speech_trial import timing_report
        run, log = self.extended_receipts()

        def first():
            return timing_report(run, log, note_receipts=True)["note_receipts"]["details"][0]

        self.assertNotIn("before_enqueue_us", first())
        trace = run["note_trace"]
        trace["stages"] = "Clock offsets"
        for row in trace["other_note_reads"] + trace["reads"]:
            t = row["read_us"]
            row.update(work_us=700, stages_us=dict(window=t+10, voice=t+180, snapshot=t+250,
                       policy=t+250, decided=t+370, write=t+390 if row["notes"] else None))
        self.assertEqual(first()["before_enqueue_us"],
                         dict(window=10, voice=170, analysis=70, snapshot=0,
                              policy=120, prepare=20, admission=310))
        marks = trace["other_note_reads"][0]["stages_us"]
        marks["voice"] = None
        self.assertEqual(first()["before_enqueue_us"]["analysis"], 240)
        self.assertIsNone(first()["before_enqueue_us"]["voice"])
        for field, invalid in (("window", 68299), ("voice", False), ("policy", 68300),
                               ("write", 69001), ("decided", None), ("write", None)):
            previous = marks[field]
            marks[field] = invalid
            with self.subTest(field=field, invalid=invalid), self.assertRaises(ValueError):
                first()
            marks[field] = previous
        del trace["reads"][1]["stages_us"]
        with self.assertRaises(ValueError):
            first()

    def test_replay_stages_bound_pitch_and_finish_before_the_next_read(self):
        from speech_trial import timing_report
        run, log = self.extended_receipts()
        trace = run["note_trace"]
        trace["stages"] = "Clock offsets"
        for row in trace["other_note_reads"] + trace["reads"]:
            t = row["read_us"]
            row.update(pitch_batch=2, pitch_work_us=70,
                       stages_us=dict(window=t+10, voice=t+180, snapshot=t+250, policy=t+250,
                                      decided=t+370, write=t+390 if row["notes"] else None))

        def verify():
            return timing_report(run, log, note_receipts=True)["note_receipts"]

        # Include a note outside the detailed window and a read with no notes.
        first = trace["other_note_reads"][0]
        idle = trace["reads"][0]
        idle.update(pitch_batch=0, pitch_work_us=0, work_us=9995, after_write_us=5)
        self.assertEqual(verify()["intended_tick"], 2)
        for record, key, value in (
            (first, "pitch_work_us", 71),
            (first["stages_us"], "voice", None),
            (idle["stages_us"], "voice", None),
            (first, "work_us", 10001),
            (idle, "after_write_us", 6),
        ):
            with self.subTest(read=record.get("read"), key=key, value=value):
                old = record[key]
                record[key] = value
                with self.assertRaises(ValueError):
                    verify()
                record[key] = old
        # A CC-only write may be accepted. A refused write stops before
        # the completed read can acquire its duration.
        idle["stages_us"]["write"] = idle["read_us"] + 440
        idle["write"] = "accepted"
        self.assertEqual(verify()["intended_tick"], 2)
        idle["write"] = "refused"
        with self.assertRaises(ValueError):
            verify()

    def test_replay_stages_cannot_lose_release_by_downgrading_to_a_legacy_trace(self):
        from speech_trial import timing_report
        run, log = self.extended_receipts()
        trace = run["note_trace"]
        trace["from_ms"] = 60
        trace["window_ms"] = 40
        trace["reads"].insert(0, trace["other_note_reads"].pop())
        trace["other_note_reads"].append(trace["reads"].pop())
        for row in trace["reads"] + trace["other_note_reads"]:
            t = row["read_us"]
            row["stages_us"] = dict(window=t, voice=t, snapshot=t, policy=t, decided=t,
                                    write=t if row["notes"] else None)
        info = timing_report(run, log, note_receipts=True)["note_receipts"]
        self.assertEqual((info["starts"], info["releases"]), (1, 1))
        del trace["other_note_reads"], trace["dropped_other_notes"]
        with self.assertRaises(ValueError):
            timing_report(run, log, note_receipts=True)

    def test_note_receipts_separate_worker_tick_from_late_port_even_without_skips(self):
        from speech_trial import timing_report
        run, log = self.receipt_fixture()
        ordinary = timing_report(run, log)
        self.assertNotIn("note_receipts", ordinary)
        report = timing_report(run, log, note_receipts=True)
        info = report.pop("note_receipts")
        self.assertEqual(report, ordinary)
        self.assertEqual(report["events"], 0)
        self.assertEqual((info["starts"], info["releases"], info["intended_tick"]), (1, 1, 2))
        self.assertEqual((info["late_on_intended_tick"], info["later_tick"]), (1, 0))
        first, release = info["details"]
        self.assertEqual((first["enqueue_from_target_us"], first["drain_from_target_us"],
                          first["port_from_target_us"], first["send_time_us"]), (-1000, 3100, 3200, 12))
        self.assertEqual(release["port_from_target_us"], 40)
        for us in (999, 1000):
            row = run["note_trace"]["reads"][0]
            row["notes"][0].update(drain_us=70000+us, sent_us=70000+us)
            log["messages"][0][1] = (86800+us)/1000
            info = timing_report(run, log, note_receipts=True)["note_receipts"]
            self.assertEqual(info["late_on_intended_tick"], int(us == 1000))

    @classmethod
    def extended_receipts(cls):
        run, log = cls.receipt_fixture()
        trace = run["note_trace"]
        for row in trace["reads"]:
            row.update(previous_wait=None, wake_delay_us=100, work_us=700, after_write_us=5,
                       pitch_batch=None, pitch_work_us=None)
        trace["start_decisions"][0]["wake_delay_us"] = 100
        trace.update(from_ms=70, other_note_reads=[trace["reads"].pop(0)], dropped_other_notes=0)
        return run, log

    def test_note_receipts_before_window_distinguish_a_later_tick_from_a_late_drain(self):
        from speech_trial import timing_report
        run, log = self.extended_receipts()
        attack = run["note_trace"]["other_note_reads"][0]
        attack["notes"][0].update(worker_grid_us=80000, drain_us=80021, sent_us=80026)
        log["messages"][0][1] = 96.826
        info = timing_report(run, log, note_receipts=True)["note_receipts"]
        self.assertEqual((info["starts"], info["releases"], info["later_tick"]), (1, 1, 1))
        self.assertEqual(info["details"][0]["port_from_target_us"], 10026)
        self.assertEqual(info["details"][0]["worker_ticks_from_target"], 1)
        self.assertEqual(info["details"][0]["read_from_target_us"], -1700)

    def test_sparse_receipts_preserve_the_grid_across_missing_silent_reads_and_skips(self):
        from speech_trial import timing_report
        run, log = self.extended_receipts()
        trace = run["note_trace"]
        last = trace["reads"][-1]
        trace.update(from_ms=200, reads=[])
        trace["other_note_reads"].append(last)
        def counts():
            info = timing_report(run, log, note_receipts=True)["note_receipts"]
            return info["starts"], info["releases"]
        self.assertEqual(counts(), (1, 1))
        last["read"] -= 1
        with self.assertRaisesRegex(ValueError, "skipped reads"):
            counts()
        event = dict(read=9, places=1, wake_delay_us=5100, work_us=500)
        run["read_timing"].update(first_skips=[event], last_skip=event, skip_events=1)
        self.assertEqual(counts(), (1, 1))
        trace["other_note_reads"].reverse()
        with self.assertRaisesRegex(ValueError, "reordered"):
            counts()

    def test_extended_receipts_account_for_the_last_release_outside_the_window(self):
        from speech_trial import timing_report
        run, log = self.extended_receipts()
        trace = run["note_trace"]
        release = trace["reads"].pop()
        trace.update(from_ms=200, reads=[])
        trace["other_note_reads"].append(release)
        run["notes"]["sounding"] = 0
        run["restored"] = dict(notes_released=[], release_dispatch=[])

        def receipts():
            return timing_report(run, log, note_receipts=True)["note_receipts"]
        self.assertEqual(receipts()["releases"], 1)
        trace["other_note_reads"].pop()
        with self.assertRaises(ValueError):
            receipts()

        # A real final release can instead belong to restoration. It
        # must match the same log but has no policy read or worker target.
        run["notes"]["sounding"] = 1
        note = dict(release["notes"][0], panel=3)
        del note["velocity"]
        run["restored"].update(notes_released=[dict(panel=3, note=84)], release_dispatch=[note])
        result = receipts()
        self.assertEqual((result["starts"], result["releases"], len(result["details"])), (1, 0, 1))
        for change in (dict(dispatch="unobserved"), dict(message=100), dict(panel=True), dict(channel=2),
                       dict(note=85), dict(sent_us=110045), dict(send_time_us=14), dict(drain_us=110041)):
            run["restored"]["release_dispatch"] = [dict(note, **change)]
            with self.subTest(change=change), self.assertRaises(ValueError):
                receipts()
        run["restored"]["release_dispatch"] = [note]
        run["restored"]["notes_released"] = []
        with self.assertRaises(ValueError):
            receipts()

    def test_sparse_receipts_check_each_copy_of_a_skip_wait(self):
        from copy import deepcopy
        from speech_trial import timing_report
        run, log = self.extended_receipts()
        trace = run["note_trace"]
        last = trace["reads"][-1]
        trace.update(from_ms=200, reads=[])
        trace["other_note_reads"].append(last)
        last["read"] -= 1
        stamp = dict(entered_us=5000, due_us=15000, returned_us=20000, uncertainty_us=3)
        event = dict(read=9, places=1, wake_delay_us=5100, work_us=500,
                     previous_wait=dict(events=1, host_wait=stamp))
        run["read_timing"].update(first_skips=[event], last_skip=deepcopy(event), skip_events=1)
        timing_report(run, log, note_receipts=True)
        run["read_timing"]["last_skip"]["previous_wait"]["events"] = True
        with self.assertRaises(ValueError):
            timing_report(run, log, note_receipts=True)

    def test_outside_receipts_require_unambiguous_window_and_timing_evidence(self):
        from speech_trial import timing_report
        for case in ("dropped", "boolean", "missing", "duplicate", "missing_wait", "sample",
                     "clock", "truncated_work", "skip", "fractional", "wake", "other_keys"):
            run, log = self.extended_receipts()
            trace = run["note_trace"]
            row, = trace["other_note_reads"]
            if case == "dropped":
                trace["dropped_other_notes"] = 1
            elif case == "boolean":
                trace["dropped_other_notes"] = False
            elif case == "missing":
                trace["other_note_reads"].clear()
            elif case == "duplicate":
                trace["reads"].insert(0, row)
            elif case == "missing_wait":
                del row["previous_wait"]
            elif case == "sample":
                trace["from_ms"] = 60
            elif case == "clock":
                row["target_grid_us"] += 1
            elif case == "truncated_work":
                row["work_us"] -= 2
            elif case == "skip":
                row["skipped_in_work"] = 1
            elif case == "fractional":
                row["due_us"] += 0.5
            elif case == "wake":
                trace["start_decisions"][0]["wake_delay_us"] += 1
            else:
                row["keys"][0].append(60)
            with self.subTest(case=case), self.assertRaises(ValueError):
                timing_report(run, log, note_receipts=True)

    def test_note_receipts_later_tick_null_grid_and_legacy(self):
        from speech_trial import timing_report
        run, log = self.receipt_fixture()
        def info():
            return timing_report(run, log, note_receipts=True)["note_receipts"]
        row, *_, release = run["note_trace"]["reads"]
        row["notes"][0].update(worker_grid_us=80000, drain_us=80021, sent_us=80044)
        log["messages"][0][1] = 96.844
        for enqueue in (69999, 70000, 70001):
            row["notes"][0]["enqueue_us"] = enqueue
            summary = info()
            self.assertEqual(summary["later_tick"], 1)
            self.assertEqual(summary["late_on_intended_tick"], 0)
            self.assertEqual(summary["details"][0]["worker_ticks_from_target"], 1)
        release["notes"][0]["worker_grid_us"] = None
        self.assertEqual(info()["unknown_grid"], 1)
        row["target_grid_us"] = None
        self.assertEqual(info()["unknown_grid"], 2)
        self.assertIsNone(info()["details"][0]["port_from_target_us"])
        run, log = self.grid_fixture()
        self.assertIsNone(info())

    def test_note_receipts_reject_omitted_reads_releases_and_admission_conflicts(self):
        from speech_trial import timing_report
        for change in ("all", "first", "middle", "release", "admission", "duration", "sample", "read"):
            run, log = self.receipt_fixture()
            trace = run["note_trace"]
            rows = trace["reads"]
            if change == "all":
                rows.clear()
            elif change == "first":
                del rows[0]
            elif change == "middle":
                del rows[2]
            elif change == "release":
                rows[-1]["notes"].clear()
            elif change == "admission":
                rows[-1]["write"] = "refused"
            elif change == "duration":
                log["message_columns"].pop()
                for m in log["messages"]:
                    m.pop()
            elif change == "sample":
                trace["start_decisions"][0]["sample"] += 1
            else:
                trace["start_decisions"][0]["read"] = 21
                del rows[0]
            with self.subTest(change=change), self.assertRaises(ValueError):
                timing_report(run, log, note_receipts=True)

    def test_note_receipts_select_by_sample_and_allow_a_preexisting_key(self):
        from speech_trial import timing_report
        run, log = self.receipt_fixture()
        trace = run["note_trace"]
        start = trace["start_decisions"][0]
        # The selected window can open on an already held key.
        del trace["reads"][0]
        start["sample"] = 2879
        info = timing_report(run, log, note_receipts=True)["note_receipts"]
        self.assertEqual((info["starts"], info["releases"]), (0, 1))
        # A start at the upper sample boundary belongs outside the window.
        trace["reads"].clear()
        start["sample"] = 26880
        self.assertEqual(timing_report(run, log, note_receipts=True)["note_receipts"]["details"], [])
        start["sample"] -= 1
        with self.assertRaises(ValueError):
            timing_report(run, log, note_receipts=True)
        # Pre-roll with no sample belongs only to a window starting at zero.
        start["sample"] = None
        timing_report(run, log, note_receipts=True)
        trace["from_ms"] = 0
        with self.assertRaises(ValueError):
            timing_report(run, log, note_receipts=True)

    def test_note_receipts_check_read_spacing_grid_steps_and_serial_drains(self):
        from speech_trial import timing_report
        for change in ("worker", "target", "spacing", "drain", "enqueue", "skip", "sample"):
            run, log = self.receipt_fixture()
            first, second, *_, last = run["note_trace"]["reads"]
            if change == "worker":
                last["notes"][0]["worker_grid_us"] = 60000
            elif change == "target":
                last.update(target_grid_us=100000, due_us=98200)
            elif change == "spacing":
                second["due_us"] = 73299
            elif change == "drain":
                # The next batch cannot drain while the first port call is in progress.
                first["notes"][0].update(sent_us=110009)
                log["messages"][0][1] = 126.809
            elif change == "enqueue":
                # A later read may begin before the drain but not before submission.
                first["notes"][0].update(enqueue_us=78301, drain_us=80000, sent_us=80021)
                log["messages"][0][1] = 96.821
            elif change == "sample":
                last["sample"] = first["sample"]
            else:
                second["skipped_in_work"] = 1
            with self.subTest(change=change), self.assertRaises(ValueError):
                timing_report(run, log, note_receipts=True)

    def test_note_receipts_keep_shared_ticks_and_signed_pre_roll(self):
        from speech_trial import timing_report
        run, log = self.receipt_fixture()
        first, second, *_, last = run["note_trace"]["reads"]
        second["due_us"] = 73300  # Exactly 5 ms after the preceding read.
        last["notes"][0]["worker_grid_us"] = 70000
        info = timing_report(run, log, note_receipts=True)["note_receipts"]
        self.assertEqual(info["earlier_tick"], 1)
        # offset_us truncates towards zero. A worker tick at -9999.5 µs
        # and a target at 70000.5 µs are exactly eight ticks apart.
        first["notes"][0]["worker_grid_us"] = -9999
        info = timing_report(run, log, note_receipts=True)["note_receipts"]
        self.assertEqual(info["details"][0]["worker_ticks_from_target"], -8)
        first["notes"][0]["worker_grid_us"] += 1
        with self.assertRaises(ValueError):
            timing_report(run, log, note_receipts=True)

    def test_note_receipts_accept_skips_repeats_and_a_batched_chord(self):
        from speech_trial import timing_report
        run, log = self.receipt_fixture()
        trace = run["note_trace"]
        first, second, *_, last = trace["reads"]
        second["sample"] = first["sample"]
        # Pace::step counts skips on the preceding read. The read index
        # always advances by one, even with a 20 ms target advance.
        second.update(read_us=83300, skipped_at_wake=1)
        del trace["reads"][2]
        for row in trace["reads"][2:]:
            row["read"] -= 1
        event = dict(read=9, places=1, wake_delay_us=5100, work_us=200)
        run["read_timing"].update(first_skips=[event], last_skip=event, skip_events=1)
        # One drain per batch, separate port calls. Releases reverse the order.
        first["notes"].append(dict(first["notes"][0], note=85, message=101, sent_us=73212))
        last["notes"].insert(0, dict(last["notes"][0], note=85, message=102, sent_us=110028))
        last["notes"][1]["message"] = 103
        for row in trace["reads"][:-1]:
            row["keys"][2].append(85)
        trace["start_decisions"].append(dict(trace["start_decisions"][0], note=85))
        run["notes"]["started"] = 2
        log["sent"].update(note_on=2, note_off=2)
        log["messages"][-1][0] = 103
        log["messages"][1:1] = [[101, 90.012, "note_on", "92 55 2C", 3, "accepted", .012],
                                [102, 126.829, "note_off", "82 55 00", 3, "accepted", .012]]
        info = timing_report(run, log, note_receipts=True)["note_receipts"]
        self.assertEqual((info["starts"], info["releases"]), (2, 2))
        first["notes"][1]["drain_us"] += 1
        with self.assertRaisesRegex(ValueError, "batch"):
            timing_report(run, log, note_receipts=True)

    def test_note_receipts_reject_partial_or_conflicting_stamps(self):
        from speech_trial import timing_report
        for bad in [dict(channel=2), dict(velocity=43), dict(note=True), dict(message=101),
                    dict(enqueue_us=68300.5), dict(drain_us=68999), dict(worker_grid_us=70001),
                    dict(worker_grid_us=80000), dict(sent_us=73197), dict(send_time_us=11),
                    dict(dispatch="unobserved")]:
            run, log = self.receipt_fixture()
            run["note_trace"]["reads"][0]["notes"][0].update(bad)
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                timing_report(run, log, note_receipts=True)
        for field in ("due_us", "target_grid_us", "read_us", "notes", "enqueue_us", "drain_us",
                      "worker_grid_us", "message", "sent_us", "send_time_us"):
            run, log = self.receipt_fixture()
            row = run["note_trace"]["reads"][0]
            del (row if field in row else row["notes"][0])[field]
            with self.subTest(field=field), self.assertRaises(ValueError):
                timing_report(run, log, note_receipts=True)
        for change in ("truncate", "duplicate", "clock", "phase", "start"):
            run, log = self.receipt_fixture()
            trace = run["note_trace"]
            row = trace["reads"][0]
            if change == "truncate":
                trace["dropped_notes"] = 1
            elif change == "duplicate":
                row["notes"] *= 2
            elif change == "clock":
                log["messages"][1][1] += .002
            elif change == "phase":
                row["target_grid_us"] -= 1
                row["notes"][0]["worker_grid_us"] -= 1
            else:
                trace["start_decisions"][0]["read"] += 1
            with self.subTest(change=change), self.assertRaises(ValueError):
                timing_report(run, log, note_receipts=True)

    def test_note_receipts_require_matching_start_counts_and_channels(self):
        from speech_trial import timing_report
        for change in ("missing", "count", "panel", "swapped", "channel", "empty", "malformed"):
            run, log = self.receipt_fixture()
            trace = run["note_trace"]
            if change == "missing":
                trace["start_decisions"] = []
            elif change == "count":
                run["notes"]["started"] = 2
            elif change == "panel":
                trace["start_decisions"][0]["panel"] = "MIXER"
            elif change == "swapped":
                trace["start_decisions"][0]["panel"] = "LEFT"
            elif change == "channel":
                log["messages"][0][3] = "9F 54 2C"
                log["messages"][1][3] = "8F 54 00"
            elif change == "empty":
                trace["reads"][0]["notes"] = []
            else:
                del trace["start_decisions"][0]["read"]
            with self.subTest(change=change), self.assertRaises(ValueError):
                timing_report(run, log, note_receipts=True)

    def test_note_receipts_command_is_opt_in_and_timing_only(self):
        import contextlib
        import io
        import json
        from unittest.mock import patch
        from speech_trial import main
        run, log = self.receipt_fixture()
        job = dict(started_unix_s=100, elapsed_s=1, result=dict(content=run))
        def command(*args):
            files = [json.dumps(dict(job=job)), json.dumps(log)]
            with patch("sys.argv", ["speech_trial", *args]), patch("pathlib.Path.read_text", side_effect=files), \
                    contextlib.redirect_stdout(io.StringIO()) as out, contextlib.redirect_stderr(io.StringIO()):
                main()
                return json.loads(out.getvalue())
        args = ("--timing-only", "report", "wire")
        self.assertNotIn("note_receipts", command(*args))
        self.assertEqual(command(*args, "--note-receipts")["note_receipts"]["late_on_intended_tick"], 1)
        with self.assertRaises(SystemExit):
            command("--note-receipts")
        with self.assertRaises(SystemExit):
            command(*args, "--note-receipts", "--linked")

    def test_grid_boundaries_are_ambiguous_and_numbered_once(self):
        from speech_trial import timing_report
        run, log = self.grid_fixture([99996, 100000, 100003, 100004, 109996, 109997,
                                      110000, 110004, 119996, 120000, 120004])
        rep = timing_report(run, log)
        self.assertEqual(rep["omitted_events"], 0)
        row, = rep["details"]
        a, b = row["port_grid"]["nominal_10ms"]
        self.assertEqual((a["start_us"], b["start_us"]), (100000, 110000))
        self.assertEqual([m["number"] for m in a["accepted"]], [104, 105])
        self.assertEqual([m["bytes"] for m in b["accepted"]], ["B1 33 07", "B1 33 08"])
        self.assertEqual([m["number"] for m in row["port_grid"]["near_boundary"]], [102, 103, 106, 107, 110])

    def test_timing_report_retains_previous_work_and_checks_truncated_phase(self):
        from speech_trial import timing_report
        from wake_probe import compare_report
        run, log = self.grid_fixture()
        probe = dict(clock="CLOCK_UPTIME_RAW", waits=[[12000, 15000, 21150]])
        event = run["read_timing"]["last_skip"]
        self.assertNotIn("previous_work", timing_report(run, log)["details"][0])
        event.update(previous_wait=None, wake_delay_us=0)
        for carry in (0, 1, 2, 3, -1, 4):
            event["previous_work"] = dict(due_gap_us=10000, start_delay_us=2000,
                                          work_us=13900, after_write_us=100 - carry,
                                          write_overhang_us=5900, overhang_us=6000 - carry)
            if carry in (-1, 4):
                with self.assertRaisesRegex(ValueError, "previous_work"):
                    timing_report(run, log)
                with self.assertRaisesRegex(ValueError, "previous_work"):
                    compare_report(run, probe)
            else:
                row, = timing_report(run, log)["details"]
                self.assertEqual(row["previous_work"], event["previous_work"])
                self.assertIn("preemption", row["previous_work_scope"])
                self.assertEqual(row["port_grid"]["nominal_10ms"][0]["start_us"], 100000)

    def test_grid_distinguishes_empty_clipped_absent_and_unretained_evidence(self):
        from speech_trial import timing_report
        run, log = self.grid_fixture()
        def grid():
            return timing_report(run, log)["details"][0]["port_grid"]

        self.assertEqual([w["accepted"] for w in grid()["nominal_10ms"]], [[], []])
        timing = run["read_timing"]
        event = timing["last_skip"]
        # Work through previous deadlines. A zero wake delay need not
        # mean the read started on time when there was no timer wait.
        event.update(previous_wait=None, wake_delay_us=0, places=2)
        log["messages"][-1][1] = 125
        event["phase"].update(write_on_send_log_us=119500, next_from_start_us=9000)
        a, b = grid()["nominal_10ms"]
        self.assertEqual(a["start_us"], 110000)
        self.assertEqual(a["accepted"], [])
        self.assertEqual(b["accepted"][0]["kind"], "note_off")
        event["phase"]["write_on_send_log_us"] += 11000
        self.assertIsNone(grid()["nominal_10ms"][1]["accepted"])
        event["phase"]["first_target_from_due_us"] = None
        self.assertIsNone(grid())
        del event["phase"]
        self.assertIsNone(grid())
        timing.update(first_skips=[], last_skip=None)
        self.assertEqual(timing_report(run, log)["omitted_events"], 1)

    def test_grid_uses_a_common_phase_allowing_microsecond_rounding(self):
        from speech_trial import timing_report
        run, log = self.grid_fixture()
        first = run["read_timing"]["last_skip"]
        phase = dict(first["phase"], write_on_send_log_us=104499)
        run["read_timing"].update(skip_events=2, last_skip=dict(first, read=11, phase=phase))
        self.assertEqual(len(timing_report(run, log)["details"]), 2)
        phase["write_on_send_log_us"] += 100
        with self.assertRaisesRegex(ValueError, "grid clock"):
            timing_report(run, log)

    def test_grid_checks_the_whole_phase_span_across_zero(self):
        from speech_trial import timing_report
        run, log = self.grid_fixture()
        timing = run["read_timing"]
        first = timing["last_skip"]
        def at(read, write):
            return dict(first, read=read, phase=dict(first["phase"], write_on_send_log_us=write))
        timing.update(first_skips=[first, at(12, 114503)], last_skip=at(14, 134497), skip_events=3)
        with self.assertRaisesRegex(ValueError, "grid clock"):
            timing_report(run, log)
        timing.update(first_skips=[at(10, 94499), at(12, 114501)], last_skip=at(14, 134502))
        self.assertEqual(len(timing_report(run, log)["details"]), 3)

    def test_probe_only_deduplicates_an_identical_final_skip(self):
        from wake_probe import compare_report
        probe = dict(clock="CLOCK_UPTIME_RAW", waits=[[12000, 15000, 21150]])
        first = dict(read=7, work_us=50, wake_delay_us=6000)
        last = dict(first, read=8)
        for bad in (first, dict(last, work_us=51)):
            with self.assertRaisesRegex(ValueError, "reordered policy skips"):
                compare_report(dict(read_timing=dict(first_skips=[first, last], last_skip=bad)), probe)

    def test_grid_rejects_reversed_writes_on_same_phase_and_gaps_without_phase(self):
        from speech_trial import timing_report
        run, log = self.grid_fixture([100500])
        event = run["read_timing"]["last_skip"]
        earlier = dict(event["phase"], write_on_send_log_us=84500)
        run["read_timing"].update(skip_events=2, last_skip=dict(event, read=11, phase=earlier))
        with self.assertRaisesRegex(ValueError, "Reordered"):
            timing_report(run, log)
        run, log = self.grid_fixture([100500])
        del run["read_timing"]["last_skip"]["phase"]["first_target_from_due_us"]
        del log["messages"][1]
        with self.assertRaisesRegex(ValueError, "Missing or reordered"):
            timing_report(run, log)

    def test_grid_rejects_more_skip_events_than_reads(self):
        from speech_trial import timing_report
        run, log = self.grid_fixture()
        run["read_timing"].update(reads=10, skip_events=11)
        with self.assertRaises(ValueError):
            timing_report(run, log)

    def test_grid_caps_the_first_target_even_without_a_wait(self):
        from speech_trial import timing_report
        run, log = self.grid_fixture()
        event = run["read_timing"]["last_skip"]
        event.update(previous_wait=None, wake_delay_us=10001)
        phase = event["phase"]
        phase.update(proposed_lead_us=7000, next_from_start_us=14999, first_target_from_due_us=22000)
        timing_report(run, log)
        phase["first_target_from_due_us"] += 1
        with self.assertRaises(ValueError):
            timing_report(run, log)

    def test_grid_checks_spacing_before_the_later_work_advance(self):
        from speech_trial import timing_report
        for work in (0, 1):
            for gap in (4999, 5000, 14999, 15000):
                run, log = self.grid_fixture()
                event = run["read_timing"]["last_skip"]
                event.update(places=1 + work, wake_delay_us=20000 - gap)
                event["phase"].update(during_alignment=0, during_work=work,
                                      next_from_start_us=gap + 10000 * work)
                with self.subTest(work=work, gap=gap):
                    if 5000 <= gap < 15000:
                        timing_report(run, log)
                    else:
                        with self.assertRaises(ValueError):
                            timing_report(run, log)

    def test_grid_accounts_for_late_controls_after_spacing_and_expired_work(self):
        from speech_trial import timing_report
        run, log = self.grid_fixture()
        event = run["read_timing"]["last_skip"]
        event.update(places=4, wake_delay_us=0, work_us=31530)
        phase = event["phase"]
        phase.update(during_alignment=1, during_work=1, for_late_write=2, prior_lead_us=1530,
                     first_target_from_due_us=11530, proposed_lead_us=7000, next_from_start_us=44530)
        timing_report(run, log)
        for bad in (True, -1, 0, 1.5, 3):
            phase["for_late_write"] = bad
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                timing_report(run, log)
        phase.update(for_late_write=2)
        event["work_us"] -= 1
        with self.assertRaisesRegex(ValueError, "late-write"):
            timing_report(run, log)

    def test_grid_rejects_impossible_counts_phases_and_handoff_lengths(self):
        from speech_trial import timing_report
        for broken in ("read", "total", "skips", "advance", "short", "wait", "work", "gaps", "sysex", "overlap"):
            run, log = self.grid_fixture([100500])
            event = run["read_timing"]["last_skip"]
            if broken == "read":
                event.update(read=0)
            elif broken == "total":
                run["read_timing"].update(reads=9)
            elif broken == "skips":
                run.update(skipped_reads=0)
            elif broken == "advance":
                event["phase"].update(during_work=1, during_alignment=1)
            elif broken == "short":
                event["phase"].update(next_from_start_us=0)
            elif broken == "wait":
                event.update(previous_wait=False)
            elif broken == "work":
                event.update(work_us=9000)
            elif broken == "gaps":
                log["gaps"] = dict(count=4)
            elif broken == "sysex":
                log["messages"][1][2:5] = ["sysex_fake", None, 1]
                log["sent"] = dict(note_on=1, note_off=1, sysex_fake=1)
            else:
                log["message_columns"].append("took_ms")
                for row in log["messages"]:
                    row.append(100)
            with self.subTest(broken=broken), self.assertRaises(ValueError):
                timing_report(run, log)

    def test_grid_rejects_incomplete_traffic_and_inconsistent_clocks(self):
        from speech_trial import timing_report
        for change in (
            lambda d: d["messages_lost"].update(entries=1),
            lambda d: d["wakes_lost"].update(exact=False),
            lambda d: d["clock"]["anchors"][0].update(unix_ms=99500),
            lambda d: d["clock"]["anchors"][1].update(log_ms=139),
            lambda d: d["message_columns"].append("number"),
            lambda d: d["messages"][1].pop(),
            lambda d: d["messages"][1].__setitem__(0, 103),
            lambda d: d["messages"][1].__setitem__(1, float("nan")),
            lambda d: d["messages"][1].__setitem__(2, "other"),
            lambda d: d["messages"][1].__setitem__(3, "B1 33 80"),
            lambda d: d["messages"][1].__setitem__(4, 2),
            lambda d: d["messages"][1].__setitem__(5, "refused"),
            lambda d: d["sent"].update(cc=2),
        ):
            run, log = self.grid_fixture([100500])
            change(log)
            with self.subTest(line=change.__code__.co_firstlineno), self.assertRaises(ValueError):
                timing_report(run, log)
        run, log = self.grid_fixture()
        run["read_timing"]["last_skip"]["phase"]["first_target_from_due_us"] += 3
        with self.assertRaisesRegex(ValueError, "target"):
            timing_report(run, log)

    def test_timing_uses_port_clock_and_keeps_old_read_brackets_distinct(self):
        from speech_trial import timing_report
        starts = [dict(panel="CENTER", note=n, velocity=64, read=i)
                  for n, i in [(58, 520), (60, 529)]]
        event = dict(read=522, places=1, wake_delay_us=1485, work_us=4922)
        timing = dict(skip_events=1, first_skips=[event], last_skip=event)
        run = dict(notes=dict(started=2), read_timing=timing,
                   note_trace=dict(dropped_starts=0, start_decisions=starts))
        log = dict(format="ps3300 send log 2", demo=False, multi_channel=True,
                   messages_lost=dict(entries=0, exact=True), refused={}, no_port={},
                   window=dict(from_ms=990, to_ms=1110),
                   message_columns=["at_ms", "kind", "bytes", "outcome"],
                   messages=[[1000, "note_on", "91 3A 40", "accepted"],
                             [1010.150, "cc", "B1 22 3C", "accepted"],
                             [1025, "cc", "B0 22 3C", "accepted"],
                             [1026, "cc", "B0 18 0E", "accepted"],
                             [1030.371, "cc", "B1 22 49", "accepted"],
                             [1100, "note_off", "81 3A 00", "accepted"],
                             [1100, "note_on", "91 3C 40", "accepted"],
                             [1101, "note_off", "81 3C 00", "accepted"]])
        row, = timing_report(run, log)["details"]
        self.assertIsNone(row["phase"])
        self.assertEqual(row["bracket_reads"], [520, 529])
        self.assertEqual(row["spacing_us"], {"CENTER CC34": [20221]})
        event["phase"] = dict(write_on_send_log_us=1025000)
        row, = timing_report(run, log)["details"]
        self.assertEqual(row["offsets_us"]["CENTER CC34"], [-14850, 5371])
        self.assertEqual(row["offsets_us"]["LEFT CC34"], [0])
        self.assertEqual(row["offsets_us"]["MIXER CC24"], [1000])
        self.assertNotIn("LEFT CC24", row["offsets_us"])
        event.pop("phase")
        event["read"] = 978
        unbounded, = timing_report(run, log)["details"]
        self.assertEqual(unbounded["bracket_reads"], [529, None])
        self.assertEqual(unbounded["spacing_us"], {})
        event.update(read=522, phase=dict(write_on_send_log_us=1025000))
        with self.assertRaisesRegex(ValueError, "clock"):
            timing_report(run, dict(log, window=dict(from_ms=1100, to_ms=1500)))
        with self.assertRaises(ValueError):
            timing_report(run, dict(log, messages=log["messages"][:-1]))

    def test_timing_command_rejects_another_takes_identical_notes(self):
        import contextlib
        import io
        import json
        from unittest.mock import patch
        from speech_trial import main
        run = dict(notes=dict(started=1), note_trace=dict(dropped_starts=0, start_decisions=[
            dict(panel="RIGHT", note=84, velocity=44, read=3)]),
            read_timing=dict(first_skips=[], last_skip=None, skip_events=0))
        job = dict(started_unix_s=100, elapsed_s=1.0, result=dict(content=run))
        log = dict(format="ps3300 send log 2", demo=False, multi_channel=True,
                   messages_lost=dict(entries=0, exact=True), refused={}, no_port={},
                   clock=dict(anchors=[dict(log_ms=0, unix_ms=99000), dict(log_ms=4000, unix_ms=103000)]),
                   message_columns=["at_ms", "kind", "bytes", "outcome"],
                   messages=[[1990, "note_on", "92 54 2C", "accepted"],
                             [3030, "note_off", "82 54 00", "accepted"]])
        def inspect(report, wire):
            files = [json.dumps(dict(job=report)), json.dumps(wire)]
            with patch("sys.argv", ["speech_trial", "--timing-only", "job", "wire"]), \
                    patch("pathlib.Path.read_text", side_effect=files), contextlib.redirect_stdout(io.StringIO()):
                main()
        # Start in the last 10 ms of a second and a 1.04 s job rounded to 1.0.
        inspect(job, log)
        for second in [99, 101]:
            with self.assertRaisesRegex(ValueError, "job time"):
                inspect(dict(job, started_unix_s=second), log)
        with self.assertRaisesRegex(ValueError, "clock"):
            inspect(job, dict(log, clock={}))

    def test_pitch_receipts_exclude_setup_and_restore_and_compare_every_value(self):
        from speech_trial import timing_report
        run = dict(notes=dict(started=1), note_trace=dict(dropped_starts=0, start_decisions=[
            dict(panel="RIGHT", note=84, velocity=44, read=3)]),
            read_timing=dict(first_skips=[], last_skip=None, skip_events=0),
            rules=[dict(outputs=[dict(output=f"P{n} fine_cents", ccs_sent=2) for n in (1, 2)])])
        log = dict(format="ps3300 send log 2", demo=False, multi_channel=True,
                   messages_lost=dict(entries=0, exact=True), refused={}, no_port={},
                   message_columns=["at_ms", "kind", "bytes", "outcome"],
                   messages=[[1, "cc", "B0 22 55", "accepted"],
                             [10, "note_on", "92 54 2C", "accepted"],
                             [20, "cc", "B0 22 3C", "accepted"],
                             [20.107, "cc", "B1 22 3C", "accepted"],
                             [40, "cc", "B0 22 49", "accepted"],
                             [40.009, "cc", "B1 22 49", "accepted"],
                             [50, "note_off", "82 54 00", "accepted"],
                             [51, "cc", "B1 22 55", "accepted"]])
        pair = timing_report(run, log)["fine_cc34"]
        self.assertEqual(pair, dict(requested=[2, 2], accepted=[2, 2], same_values=True, max_skew_us=107))
        log["messages"][3][2] = "B1 22 3D"
        pair = timing_report(run, log)["fine_cc34"]
        self.assertFalse(pair["same_values"])
        self.assertIsNone(pair["max_skew_us"])
        del log["messages"][3]
        self.assertEqual(timing_report(run, log)["fine_cc34"]["accepted"], [2, 1])

    def test_wire_needs_matching_decisions_and_owned_releases(self):
        from speech_trial import check_wire
        start = dict(panel="CENTER", note=58, velocity=44)
        trace = dict(dropped_starts=0, start_decisions=[start])
        def receipts(n, end):
            return [dict(id=f"r2_{i}", outputs=[dict(output=f"P2 reso_{i}",
                         ccs_sent=1 if i == 1 else n, last_cc=value)])
                    for i, value in enumerate(end, 1)]
        run = dict(notes=dict(started=1), note_trace=trace, rules=receipts(2, (72, 77, 84)))
        log = dict(format="ps3300 send log 2", demo=False, multi_channel=True,
                   messages_lost=dict(entries=0, exact=True), refused={}, no_port={},
                   message_columns=["at_ms", "kind", "bytes", "outcome"],
                   messages=[[0, "note_on", "91 3A 2C", "accepted"],
                             [1, "cc", "B1 33 48", "accepted"],
                             [1.1, "cc", "B1 34 4A", "accepted"],
                             [1.2, "cc", "B1 35 59", "accepted"],
                             [50, "cc", "B1 34 4D", "accepted"],
                             [50.1, "cc", "B1 35 54", "accepted"],
                             [100, "note_off", "81 3A 00", "accepted"]])
        self.assertEqual(check_wire(run, log, linked=True), [(72, 74, 89), (72, 77, 84)])
        # Removing an entire intermediate pair still leaves two measured
        # positions and no partial groups. The runner knows it asked for three.
        third = dict(run, rules=receipts(3, (72, 77, 84)))
        full = log["messages"][:4] + [[25, "cc", "B1 34 52", "accepted"],
                                     [25.1, "cc", "B1 35 52", "accepted"]] + log["messages"][4:]
        self.assertEqual(check_wire(third, dict(log, messages=full), linked=True),
                         [(72, 74, 89), (72, 82, 82), (72, 77, 84)])
        for rules in [third["rules"], receipts(2, (72, 82, 82)), run["rules"][:2],
                      run["rules"] + run["rules"][:1], []]:
            with self.subTest(rules=rules), self.assertRaisesRegex(ValueError, "CENTER"):
                check_wire(dict(run, rules=rules), log, linked=True)
        for bad in [log["messages"][:-1], log["messages"][:4] + log["messages"][5:],
                    [log["messages"][0]] + log["messages"], log["messages"][:-1] + [[100, "note_off", "80 3A 00", "accepted"]]]:
            with self.assertRaises(ValueError):
                check_wire(run, dict(log, messages=bad), linked=True)
        start["note"] = 59
        with self.assertRaises(ValueError):
            check_wire(run, log)

    def test_linked_screen_needs_the_four_logs_before_reading_audio(self):
        import contextlib
        import io
        from unittest.mock import patch
        from speech_trial import main
        errors = io.StringIO()
        with patch("sys.argv", ["speech_trial", "--linked", ".", "a", "b", "c", "d"]), \
                patch("speech_trial.take", side_effect=AssertionError("audio opened")), \
                contextlib.redirect_stderr(errors), self.assertRaises(SystemExit) as exc:
            main()
        self.assertEqual(exc.exception.code, 2)
        self.assertIn("--wire", errors.getvalue())

    def setUp(self):
        from speech_trial import Score
        self.a = Score(87, 85, 1, 7.9, 17.3, 860, 175, 18, 49, .436)
        self.b = Score(87, 85, 7, 7., 4.5, 870, 179, 22, 52, .445)

    def test_better_sixth_cannot_hide_lost_upper_band_or_poorer_fifth(self):
        from speech_trial import decide
        bad = replace(self.b, fifth=8.5, upper=0, estoi=.408)
        verdict, reasons = decide([self.a, self.a], [bad, bad])
        self.assertEqual(verdict, "keep baseline")
        self.assertEqual(set(reasons), {"fifth", "upper", "estoi"})

    def test_require_repeatable_gain_and_evidence_before_listening(self):
        from speech_trial import decide
        for trial in [self.a, replace(self.b, common=0), replace(self.b, sixth=float("inf"))]:
            self.assertEqual(decide([self.a, self.a], [self.b, trial])[0], "repeat")
        self.assertEqual(decide([self.a, self.a], [self.b, self.b])[0], "blind listen")

    def test_only_one_policy_parameter_can_change(self):
        from speech_trial import change
        a = dict(name="A", description="A", rules=[{"cap": [0, 24]}], waveform="saw")
        b = dict(a, name="B", description="B", rules=[{"cap": [0, 12]}])
        self.assertEqual(change(a, b), ("rules.0.cap.1", 24, 12))
        for invalid in [a, dict(b, waveform="pulse"), dict(b, more=1)]:
            with self.assertRaises(ValueError):
                change(a, invalid)

    def test_linked_requires_frozen_quick_and_only_the_reviewed_triple(self):
        from speech_trial import Take, validate, probe
        a = Take("source", "1", 10, probe("quick-speech"), 6, "device", "a")
        b = replace(a, sample="2", start=20, policy=probe("linked-center"))
        def trial(a, b):
            return validate([a, b, replace(b, sample="3", start=30),
                             replace(a, sample="4", start=40)], linked=True)
        self.assertEqual(trial(a, b)[0], "r2_1 + r2_2 + r2_3")
        for bad in [dict(b.policy, voice_gate_dbfs=-60), dict(b.policy, rules=b.policy["rules"][1:])]:
            with self.assertRaises(ValueError):
                trial(a, replace(b, policy=bad))
        with self.assertRaises(ValueError):
            trial(replace(a, policy=dict(a.policy, voice_gate_dbfs=-60)), b)
        b.policy["rules"][5]["map"]["to"][0] += .01
        with self.assertRaises(ValueError):
            trial(a, b)

    def test_both_trials_must_close_both_gaps_and_preserve_the_same_attacks(self):
        from speech_trial import VowelScore, decide_linked
        a = VowelScore(1000, 28., 15., 18., .5, 80, 44, 14, 6, (7, 34))
        b = replace(a, aligned=20., own=22.)
        controls = [a, replace(a, aligned=16., own=19.)]
        self.assertEqual(decide_linked(controls, [b, b])[0], "advance")
        for change in (dict(aligned=18.9), dict(own=21.9), dict(own=40.), dict(correlation=.4),
                       dict(pitch=79), dict(attacks=(7, 35)), dict(motion=5), dict(own=None),
                       dict(active=999), dict(upper=float("nan"))):
            self.assertNotEqual(decide_linked(controls, [b, replace(b, **change)])[0], "advance")
        self.assertNotEqual(decide_linked([replace(a, attacks=())] * 2, [b, b])[0], "advance")

    def test_bright_onsets_distinguish_sustained_bleed_from_an_attack(self):
        import numpy as np
        from speech_trial import attacks
        ref = np.full(110, np.nan)
        ref[10:17] = ref[44:50] = ref[78] = 4300
        self.assertEqual(attacks(ref, np.roll(ref, 8)), (10, 44))
        self.assertEqual(attacks(ref, np.ones_like(ref)), ())
        self.assertEqual(attacks(ref, np.roll(ref, 17)), ())

    def test_repeated_take_or_changed_conditions_cannot_count_as_replication(self):
        from speech_trial import Take, validate
        a = Take("source", "1", 10, {"name": "A", "cap": 24}, 6, "device", "file")
        b = replace(a, sample="2", start=20, policy={"name": "B", "cap": 12})
        c, d = replace(b, sample="3", start=30), replace(a, sample="4", start=40)
        self.assertEqual(validate([a, b, c, d]), ("cap", 24, 12))
        for wrong in [b, replace(c, sample="2"), replace(c, source="other"), replace(c, device="other"),
                      replace(c, gain=3), replace(c, policy=a.policy), replace(c, start=41)]:
            with self.assertRaises(ValueError):
                validate([a, b, wrong, d])


class TracedReadTest(unittest.TestCase):
    probe = dict(clock="CLOCK_UPTIME_RAW", waits=[[12000, 15000, 16490]])

    def setUp(self):
        stamp = dict(entered_us=6000, due_us=15000, returned_us=16489, uncertainty_us=1)
        self.row = dict(read=73, read_us=724999, due_us=723501, wake_delay_us=1497,
                        previous_wait=dict(events=1, host_wait=stamp), work_us=654,
                        after_write_us=18, pitch_batch=3, pitch_work_us=212,
                        skipped_at_wake=0, skipped_in_work=0)
        self.run = dict(read_timing={}, note_trace=dict(reads=[self.row],
                        start_decisions=[dict(read=73), dict(read=73)]))

    def test_two_attacks_on_one_late_read_have_one_comparison(self):
        row, = compare_report(dict(results=self.run), self.probe)
        self.assertEqual((row["read"], row["path"], row["outcome"]),
                         (73, "policy_read", "coincident_returns"))
        for field in ("wake_delay_us", "work_us", "after_write_us", "pitch_batch", "pitch_work_us"):
            self.assertEqual(row[field], self.row[field])

    def test_one_wait_for_a_chord_outside_the_window(self):
        self.row.update(notes=[dict(note=66), dict(note=66)])
        trace = self.run["note_trace"]
        trace.update(reads=[], other_note_reads=[self.row], dropped_other_notes=0)
        row, = compare_report(self.run, self.probe)
        self.assertEqual((row["read"], row["path"], row["outcome"]),
                         (73, "policy_read", "coincident_returns"))
        for read in (73, 74):
            trace["reads"] = [dict(self.row, read=read)]
            with self.subTest(read=read), self.assertRaises(ValueError):
                compare_report(self.run, self.probe)
        trace["reads"] = []
        self.row.update(skipped_at_wake=1)
        skip = dict(self.row, places=1)
        self.run["read_timing"].update(first_skips=[skip], last_skip=skip)
        row, = compare_report(self.run, self.probe)
        self.assertEqual(row["path"], "policy")
        self.row.update(previous_wait=None)
        with self.assertRaisesRegex(ValueError, "Conflicting"):
            compare_report(self.run, self.probe)

    def test_absent_stamps_and_old_reports_are_distinct(self):
        self.row.update(previous_wait=None, wake_delay_us=1000, pitch_batch=0)
        row, = compare_report(self.run, self.probe)
        self.assertEqual(row["outcome"], "no_wait_stamp")
        self.row.update(wake_delay_us=999)
        self.assertEqual(compare_report(self.run, self.probe), [])
        self.row.update(wake_delay_us=1497)
        del self.row["previous_wait"]
        self.assertEqual(compare_report(self.run, self.probe), [])

    def test_an_outside_read_cannot_reuse_an_overlapping_wait_with_one_edge_changed(self):
        from copy import deepcopy
        later = deepcopy(self.row)
        later.update(read=74, due_us=733501, read_us=734999, notes=[dict(note=66)])
        self.run["note_trace"].update(other_note_reads=[later], dropped_other_notes=0)
        stamp = later["previous_wait"]["host_wait"]
        stamp["entered_us"] += 1
        with self.assertRaises(ValueError):
            compare_report(self.run, self.probe)
        # Quantization and clock uncertainty can obscure an adjacent boundary.
        stamp.update(entered_us=16487, due_us=25000, returned_us=26489)
        self.assertEqual(len(compare_report(self.run, self.probe)), 2)
        stamp["entered_us"] -= 1
        self.run["note_trace"]["reads"] = []
        self.run["read_timing"]["last_skip"] = dict(self.row, places=1)
        with self.assertRaises(ValueError):
            compare_report(self.run, self.probe)

    def test_skip_wait_requires_a_clean_event_on_every_copy(self):
        from copy import deepcopy
        self.run["note_trace"]["reads"] = []
        skip = dict(self.row, places=1)
        timer = skip["previous_wait"]
        timer.update(fallback=False, timeouts=0, interrupts=0, kernel_ms=10.489)
        timing = self.run["read_timing"]
        timing.update(first_skips=[skip], last_skip=skip)
        row, = compare_report(self.run, self.probe)
        self.assertEqual(row["outcome"], "coincident_returns")
        for change in (dict(events=True), dict(events=0), dict(interrupts=False), dict(timeouts=1),
                       dict(fallback=True), dict(fallback=0), dict(kernel_ms=0), dict(kernel_ms=float("nan"))):
            for duplicate in (True, False):
                timing.update(first_skips=[skip] if duplicate else [], last_skip=deepcopy(skip))
                timing["last_skip"]["previous_wait"].update(change)
                with self.subTest(change=change, duplicate=duplicate), self.assertRaises(ValueError):
                    compare_report(self.run, self.probe)

    def test_a_decision_or_a_target_cannot_replace_a_real_wait(self):
        trace = self.run["note_trace"]
        trace.update(reads=[], start_decisions=[self.row])
        self.assertEqual(compare_report(self.run, self.probe), [])
        trace.update(other_note_reads=[dict(self.row, previous_wait=None, target_grid_us=725000,
                                            notes=[dict(note=66)])], dropped_other_notes=0)
        row, = compare_report(self.run, self.probe)
        self.assertEqual(row["outcome"], "no_wait_stamp")

    def test_a_skip_visible_in_both_reports_is_counted_once(self):
        self.row.update(skipped_at_wake=1)
        skip = dict(self.row, places=1)
        self.run["read_timing"].update(first_skips=[skip], last_skip=skip)
        row, = compare_report(self.run, self.probe)
        self.assertEqual((row["read"], row["path"]), (73, "policy"))
        for changes in (dict(skipped_at_wake=0), dict(previous_wait=None), dict(work_us=600)):
            self.run["note_trace"]["reads"] = [dict(self.row, **changes)]
            with self.subTest(changes=changes), self.assertRaises(ValueError):
                compare_report(self.run, self.probe)

    def test_unfinished_read_cannot_claim_zero_skips(self):
        self.row.update(work_us=None, after_write_us=None, skipped_at_wake=None, skipped_in_work=None)
        self.assertEqual(compare_report(self.run, self.probe), [])

    def test_stopped_read_reports_the_late_wait_without_claiming_a_skip_count(self):
        self.row.update(work_us=None, after_write_us=None, skipped_at_wake=None, skipped_in_work=None)
        self.run.update(stopped="stale write", ticks=73, read_timing=dict(reads=72))
        row, = compare_report(self.run, self.probe)
        self.assertEqual((row["read"], row["path"], row["outcome"]), (73, "policy_stopped", "coincident_returns"))
        self.assertIsNone(row["places"])
        self.assertIsNone(row["work_us"])
        for change in [dict(stopped=None), dict(ticks=74), dict(ticks=73.0), dict(read_timing=dict(reads=73))]:
            self.assertEqual(compare_report(dict(self.run, **change), self.probe), [])
        # The host stamps are emitted only for late returns. A fabricated
        # punctual stamp must still be rejected on a stopped read.
        self.row.update(read_us=723522, wake_delay_us=21)
        self.row["previous_wait"]["host_wait"].update(returned_us=15020)
        with self.assertRaisesRegex(ValueError, "Inconsistent policy host wait"):
            compare_report(self.run, self.probe)
        self.row["previous_wait"] = None
        self.assertEqual(compare_report(self.run, self.probe), [])

    def test_pitch_batch_is_bounded_even_when_work_is_unfinished(self):
        # Starting just short of a 5 ms boundary, 21 ms can cross five.
        self.row.update(pitch_batch=5)
        row, = compare_report(self.run, self.probe)
        self.assertEqual(row["pitch_batch"], 5)
        stopped = dict(self.row, work_us=None, after_write_us=None, skipped_at_wake=None, skipped_in_work=None)
        for read in (self.row, stopped):
            for changes in (dict(pitch_batch=6), dict(pitch_batch=False), dict(pitch_work_us=None),
                            dict(pitch_work_us=-1)):
                self.run["note_trace"]["reads"] = [dict(read, **changes)]
                with self.subTest(work_us=read["work_us"], changes=changes), self.assertRaises(ValueError):
                    compare_report(self.run, self.probe)

    def test_skip_phase_and_trace_must_agree_on_where_a_place_was_lost(self):
        self.row.update(skipped_at_wake=1)
        skip = {k: self.row[k] for k in ("read", "work_us", "after_write_us", "wake_delay_us", "previous_wait")}
        skip.update(places=1, phase=dict(during_work=0))
        self.run["read_timing"].update(first_skips=[skip], last_skip=skip)
        row, = compare_report(self.run, self.probe)
        self.assertEqual(row["path"], "policy")
        self.row.update(skipped_at_wake=0, skipped_in_work=1)
        with self.assertRaises(ValueError):
            compare_report(self.run, self.probe)
        skip["phase"]["during_work"] = 1
        row, = compare_report(self.run, self.probe)
        self.assertEqual(row["path"], "policy")
        for wrong in (True, 1.0):
            self.run["read_timing"]["last_skip"] = dict(skip, phase=dict(during_work=wrong))
            with self.subTest(wrong=wrong), self.assertRaises(ValueError):
                compare_report(self.run, self.probe)

    def test_duplicate_or_contradictory_reads_fail(self):
        timer = self.row["previous_wait"]
        bad = dict(timer, host_wait=dict(timer["host_wait"], returned_us=16500))
        for changes in (dict(previous_wait=bad), dict(read=True), dict(skipped_in_work=False),
                        dict(previous_wait=dict(timer, fallback=True)), dict(read_us=724998.5),
                        dict(pitch_work_us=655), dict(wake_delay_us=1499)):
            self.run["note_trace"]["reads"] = [dict(self.row, **changes)]
            with self.subTest(changes=changes), self.assertRaises(ValueError):
                compare_report(self.run, self.probe)
        for number in (73, 74):
            self.run["note_trace"]["reads"] = [self.row, dict(self.row, read=number)]
            with self.subTest(number=number), self.assertRaises(ValueError):
                compare_report(self.run, self.probe)

    def test_invalid_duplicate_wait_fields_fail_before_deduplication(self):
        from copy import deepcopy
        self.row.update(skipped_at_wake=1)
        self.row["previous_wait"]["host_wait"]["arm_delay_us"] = 0
        skip = dict(self.row, places=1)
        self.run["read_timing"].update(first_skips=[skip], last_skip=skip)
        for target in ("trace", "last", "unfinished"):
            for field, value in (("arm_delay_us", False), ("uncertainty_us", True)):
                case = deepcopy(self.run)
                if target == "last":
                    entry = case["read_timing"]["last_skip"] = deepcopy(skip)
                else:
                    entry = case["note_trace"]["reads"][0] = deepcopy(self.row)
                    if target == "unfinished":
                        case["read_timing"] = {}
                        entry.update(work_us=None, after_write_us=None, skipped_at_wake=None, skipped_in_work=None)
                entry["previous_wait"]["host_wait"][field] = value
                with self.subTest(target=target, field=field), self.assertRaises(ValueError):
                    compare_report(case, self.probe)

    def test_one_wait_cannot_serve_two_reads_with_different_uncertainties(self):
        timer = self.row["previous_wait"]
        changed = dict(timer, host_wait=dict(timer["host_wait"], uncertainty_us=2))
        later = dict(self.row, read=74, due_us=733501, read_us=734999, previous_wait=changed)
        self.run["note_trace"]["reads"].append(later)
        with self.assertRaises(ValueError):
            compare_report(self.run, self.probe)
        self.row.update(skipped_at_wake=1)
        self.run["read_timing"]["last_skip"] = dict(self.row, places=1)
        with self.assertRaises(ValueError):
            compare_report(self.run, self.probe)
