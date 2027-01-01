"""Offline attack diagnostics. Each operation acts on arrays or message records."""
import unittest

import numpy as np


class RightEventTest(unittest.TestCase):
    def test_previous_note_off_is_strictly_before_each_burst_on_each_panel(self):
        import json
        from pathlib import Path
        from unittest.mock import patch
        from right_events import inspect

        # The two early receipts put policy zero at 3000 ms. The source
        # starts 2 ms later. None of the releases is in the detail window.
        starts = [dict(panel=p, note=k, velocity=64, read_us=t*1000, sample=(t-2)*48-1)
                  for p, k, t in [("LEFT", 60, 12), ("CENTER", 58, 13),
                                  ("RIGHT", 84, 14), ("LEFT", 53, 62)]]
        notes = [dict(channel=i, note=s["note"], velocity=64, dispatch="accepted",
                      message=i, sent_us=s["read_us"]) for i, s in enumerate(starts[:2], 1)]
        trace = dict(reads=[dict(notes=notes)], start_decisions=starts, sample_rate=48000,
                     dropped_reads=0, dropped_notes=0, dropped_starts=0)
        synth = dict(input="synth", device="fixture", saved_wav="synth.wav")
        replay = dict(file="voice.wav", sample_rate=48000, saved=dict(files=[synth]))
        run = dict(notes=dict(started=4), note_trace=trace, replay=replay, skipped_reads=0, late_ticks=0)
        log = dict(format="ps3300 send log 2", demo=False, multi_channel=True, global_channel=1,
                   messages_lost=dict(entries=0, exact=True), refused={}, no_port={},
                   window=dict(from_ms=2900, to_ms=3400),
                   message_columns=["number", "at_ms", "kind", "bytes", "outcome"],
                   messages=[[1, 3012, "note_on", "90 3C 40", "accepted"],
                             [2, 3013, "note_on", "91 3A 40", "accepted"],
                             [3, 3014, "note_on", "92 54 40", "accepted"],
                             [4, 3042.125, "note_off", "80 3C 00", "accepted"],
                             [5, 3062, "note_on", "90 35 40", "accepted"],
                             [6, 3101.999, "note_off", "80 35 00", "accepted"],
                             [7, 3101.999, "note_off", "82 54 00", "accepted"],
                             [8, 3102, "note_off", "81 3A 00", "accepted"]])
        bright = np.full(60, np.nan)
        bright[[4, 10, 20, 25]] = 1.
        report = json.dumps(dict(input=dict(file="takes/voice.wav"), job=dict(result=dict(content=run))))
        with patch("right_events.capture"), patch("right_events.wire_evidence", return_value=(run, log)), \
                patch("right_events.load", return_value=report), \
                patch("right_events.sr.high_band", return_value=bright), \
                patch("right_events.sr.samples", return_value=np.zeros(4800)):
            def read(**options):
                return inspect(Path("."), None, None, **options)["events"]
            self.assertNotIn("previous_note_off", read()[0])
            rows = read(releases=True)
            left = dict(key=53, source_ms=99.999)
            with self.subTest(source_times=True):
                self.assertEqual([r.get("previous_note_off") for r in rows], [
                    dict(LEFT=None, CENTER=None),
                    dict(LEFT=dict(key=60, source_ms=40.125), CENTER=None),
                    dict(LEFT=left, CENTER=None),
                    dict(LEFT=left, CENTER=dict(key=58, source_ms=100.))])

            # With source zero at 1000.003 ms, 1100.003 - 1000.003
            # falls just below 100 in binary. A one-sample cursor shift
            # paired with 21 us also moves the estimate by only 1/6 us.
            shifted = [[n, round(at - 3002 + 1000.003, 3), *fields]
                       for n, at, *fields in log["messages"]]
            with patch.dict(log, messages=shifted, window=dict(from_ms=900, to_ms=1400)):
                for step in (0, 1, -1):
                    decisions = [dict(s, sample=s["sample"]+step, read_us=s["read_us"]+21*step)
                                 for s in starts]
                    with self.subTest(step=step), patch.dict(trace, start_decisions=decisions):
                        moved = read(releases=True)
                        self.assertEqual(moved[2]["previous_note_off"], dict(LEFT=left, CENTER=None))
                        self.assertEqual(moved[3]["previous_note_off"], rows[3]["previous_note_off"])

            # The last release has no matching detail receipt. Its label
            # alone must not authorize a CC or a note-on as a release.
            last = log["messages"][-1]
            for column, value in [(0, 9), (1, 3101), (1, np.inf), (1, 3500), (3, "B1 3A 00"),
                                  (3, "91 3A 00"), (3, "81 3A 01"), (3, "80 3A 00"),
                                  (4, "refused")]:
                with self.subTest(column=column, value=value), self.assertRaises(ValueError):
                    log["messages"][-1] = last[:column] + [value] + last[column+1:]
                    read(releases=True)
            log["messages"][-1] = last
            log["messages"].append([9, 3103, "other", "81 3A 00", "accepted"])
            with self.assertRaises(ValueError):
                read(releases=True)

    def test_carrier_bands_hold_the_source_span_and_preserve_absolute_levels(self):
        from speech_return import carrier_levels
        t = np.arange(2400)/24000
        lo, hi = [np.sin(2*np.pi*hz*t) for hz in (5300, 7300)]
        # A loud distractor in the gap must not enter either narrow band.
        noise = .5*np.sin(2*np.pi*6300*t)
        x = noise + np.where(t < .04, .02*lo+.04*hi, .004*lo+.002*hi)
        for lag, amplitudes in [(0, [.02, .04]), (40, [.004, .002])]:
            np.testing.assert_allclose(carrier_levels(x, (0, 40), lag),
                                       20*np.log10(np.array(amplitudes)/np.sqrt(2)), atol=.001)
        self.assertEqual(carrier_levels(np.zeros(480), (0, 20), 0), (-120., -120.))
        for delay in (-5, 65):
            with self.assertRaises(ValueError):
                carrier_levels(x, (0, 40), delay)
        with self.assertRaises(ValueError):
            carrier_levels(x*np.nan, (0, 40), 0)

    def test_balance_uses_every_window_and_a_fixed_delay_without_following_the_loudest_return(self):
        from right_events import balance_db
        t = np.arange(2400) / 24000
        low = np.sin(2*np.pi*4000*t)
        high = np.sin(2*np.pi*6000*t)
        x = low+2*high
        x[960:] = (high+2*low)[960:]
        # The two 40 ms spans contain opposite power ratios.
        self.assertAlmostEqual(balance_db(.01*x, (0, 40), 0), 6.0206, places=3)
        self.assertAlmostEqual(balance_db(.03*x, (0, 40), 40), -6.0206, places=3)
        # Include the three windows straddling the switch. Their spectral
        # leakage makes the combined result slightly different from 0 dB.
        hz = np.fft.rfftfreq(480, 1/24000)
        total = sum(abs(np.fft.rfft(x[i:i+480]*np.hanning(480)))**2 for i in range(0, 1441, 120))
        ratio = total[(hz >= 5000) & (hz < 7900)].sum() / total[(hz >= 3000) & (hz < 5000)].sum()
        self.assertAlmostEqual(balance_db(.01*x, (0, 80), 0), 10*np.log10(ratio), places=8)
        self.assertIsNone(balance_db(np.zeros_like(x), (0, 40), 0))
        with self.assertRaises(ValueError):
            balance_db(x, (0, 50), 55)

    def test_balance_places_the_5000_hz_bin_in_the_upper_band_once(self):
        from right_events import balance_db
        tone = np.sin(2*np.pi*5000*np.arange(480)/24000)
        # A periodic tone at a bin centre under a Hann window has about
        # one sixth of its power in the lower neighbour and five sixths above.
        self.assertAlmostEqual(balance_db(tone, (0, 20), 0), 10*np.log10(5), delta=.05)

    def test_decisions_and_port_evidence_are_separate(self):
        from right_events import attack_details
        def row(n, value):
            return dict(sample=n*480-1, read=n, read_us=n*10000, read_ok=True,
                        right_request=value, right_applied=value, right_before=0,
                        trim_db=0, high_dbfs=-50, reference_dbfs=-12, room_top_dbfs=-36,
                        confirmed_age_ms=210)
        detail = dict(from_ms=0, window_ms=500, sample_rate=48000, global_channel=2,
                      same_route=True, messages_lost=0, dropped_reads=0, dropped_sends=0,
                      reads=[row(n, 11 if n == 11 else 0 if n == 12 else None) for n in range(1, 51)],
                      sends=[], prior_accepted=None, sends_until_us=520000)
        def read(data, log=()):
            return attack_details(data, log, 2, 48000, 700, (100, 125))
        self.assertEqual(read(detail)["peak_request"], 11)
        self.assertEqual(read(detail)["accepted"], [])
        self.assertIsNone(read(dict(detail, reads=[row(n, None) for n in range(1, 51)]))["peak_request"])
        self.assertIsNone(attack_details(detail, [], 2, 48000, 700, (470, 490)))
        port = [dict(number=17, at_ms=813., bytes="b1 18 0b", kind="cc", outcome="accepted")]
        receipt = dict(message=17, sent_us=113000, value=11, dispatch="accepted")
        good = dict(detail, sends=[receipt])
        self.assertEqual(read(good, port)["accepted"], [11])
        for bad in [dict(same_route=False), dict(messages_lost=1), dict(dropped_sends=1),
                    dict(sends=[]), dict(sends=[dict(receipt, sent_us=114000)]),
                    dict(sends=[dict(receipt, value=9)]), dict(global_channel=1),
                    dict(reads=detail["reads"][:10]+detail["reads"][11:])]:
            with self.subTest(bad=list(bad)), self.assertRaises(ValueError):
                read(dict(good, **bad), port)

    def test_a_high_band_event_can_span_overlapping_windows(self):
        from right_events import bursts
        self.assertEqual(bursts([np.nan, 7., 4., np.nan, 2.]), [(5, 30), (20, 40)])

    def test_matching_message_numbers_are_required_on_the_same_clock(self):
        from right_events import time_base
        starts = [dict(sample=4799, read_us=101000), dict(sample=9599, read_us=202000)]
        notes = [dict(channel=3, note=48, velocity=v, dispatch="accepted",
                      message=k, sent_us=k*100000) for k, v in [(1, 60), (2, 0)]]
        trace = dict(reads=[dict(notes=notes)], start_decisions=starts, sample_rate=48000)
        messages = [dict(at_ms=3100., number=1, bytes="92 30 3C", kind="note_on"),
                    dict(at_ms=3200., number=2, bytes="82 30 00", kind="note_off")]
        self.assertEqual(time_base(trace, messages), (3001.5, 1.0))
        for bad in (dict(number=3), dict(at_ms=3201.), dict(bytes="81 30 00"),
                    dict(bytes="82 31 00"), dict(kind="cc")):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                time_base(trace, [messages[0], dict(messages[1], **bad)])
        with self.assertRaises(ValueError):
            time_base(dict(trace, start_decisions=[starts[0], dict(starts[1], read_us=220000)]), messages)

    def test_resonators_move_even_when_the_mixer_stays_closed(self):
        from right_events import event
        controls = [(50., 24, 0), (118., 51, 104), (119., 52, 90), (120., 53, 88), (155., 24, 3)]
        power = np.full(60, 1e-8)
        power[24] = 1e-6
        row = event((100, 125), controls, power)
        self.assertEqual(row["right_peak"], 0)
        self.assertEqual(row["resonator_writes"], 3)
        self.assertEqual(row["return_peak_dbfs"], -60)
        self.assertEqual(row["return_peak_ms"], 130)
        self.assertIsNone(row["right_peak_send_ms"])
        self.assertIsNone(event((100, 125), controls[1:], power)["right_peak"])
        self.assertIsNone(event((100, 125), [(110., 24, 0)], power)["right_peak"])
        self.assertIsNone(event((100, 125), [(110., 24, 5)], power)["right_peak"])
        controls[0] = (50., 24, 6)
        self.assertEqual(event((100, 125), controls, power)["right_peak"], 6)
        controls.insert(1, (117., 24, 13))
        row = event((100, 125), controls, power)
        self.assertEqual((row["right_peak"], row["right_peak_send_ms"]), (13, 117.))
