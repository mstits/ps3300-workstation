# Credits

The project's own code, presets, pages and recordings are under the [MIT licence](../LICENSE). The parts
below rest on other people's work and keep their own terms.

The [twelve recordings](audio/README.md) in `docs/audio` were made with this app on the author's own
instrument. They are offered under the MIT licence like everything else here. Spoken excerpts from
[VocalSet](#vocalset) steered four of them.

## VocalSet

VocalSet is a set of recordings of singers, made by Julia Wilkins, Prem Seetharaman, Alison Wahl and
Bryan Pardo.

- **Source:** version 1.2, [doi.org/10.5281/zenodo.1442513](https://doi.org/10.5281/zenodo.1442513).
- **Licence:** [Creative Commons Attribution 4.0](https://creativecommons.org/licenses/by/4.0/).

No recording from VocalSet is in this repository. What was made with it:

| Here | What was changed |
| :--- | :--- |
| [The vowel table](../crates/ps3300-core/src/voice_match_vowels.json) that Match mode starts from | Sung notes of the 11 odd-numbered singers were turned into settings for the synth's resonators, cutoff and volume, and thinned to 96. [The solver](../crates/ps3300-mcp/tests/vowel_table.rs) makes the file again from the recordings |
| [The held-out vowels](../crates/ps3300-core/src/voice_match/held_out_vowels.json) that the tests of Match's push read | Sung notes of the nine even-numbered singers, female2, 4, 6 and 8 and male2, 4, 6, 8 and 10, were measured as spectral envelopes and averaged to one a singer and vowel. The same solver makes the file |
| Four recordings of the synth: [f1 A](audio/spoken-f1-a.wav), [f1 B](audio/spoken-f1-b.wav), [m1 A](audio/spoken-m1-a.wav), [m1 B](audio/spoken-m1-b.wav) | Two spoken excerpts steered the synth's controls. You hear the synth, and none of the original recording is mixed in |
| Figures in the [lab notebook](../reference/measured-response.md) and the lab pages | Pitch, level and spectrum were measured from the recordings |
| Numbers in the code that say how a voice is read, those under [GTSinger](#gtsinger) among them | They were set from readings of the recordings |

## GTSinger

GTSinger is a set of recordings of singers, made by Yu Zhang, Changhao Pan, Wenxiang Guo, Ruiqi Li,
Zhiyuan Zhu, Jialei Wang, Wenhao Xu, Jingyu Lu, Zhiqing Hong, Chuxin Wang, LiChao Zhang, Jinzheng He,
Ziyue Jiang, Yuxin Chen, Chen Yang, Jiecheng Zhou, Xinyu Cheng and Zhou Zhao.

- **Source:** [github.com/GTSinger/GTSinger](https://github.com/GTSinger/GTSinger), and the paper
  [GTSinger: A Global Multi-Technique Singing Corpus with Realistic Music Scores for All Singing
  Tasks](https://arxiv.org/abs/2409.13832).
- **Licence:** [Creative Commons Attribution-NonCommercial-ShareAlike
  4.0](https://creativecommons.org/licenses/by-nc-sa/4.0/). It does not allow commercial use.

These numbers in the app were set or fitted on its three English singers, together with VocalSet or
other recordings:

| Numbers | What they are | How GTSinger was used |
| :--- | :--- | :--- |
| `VOICING_PRIOR_KEY`, `VOICING_PRIOR` in [policy.rs](../crates/ps3300-core/src/policy.rs) | The plain singing that head voice and fry are read against | Averages over its three singers and VocalSet's 20 |
| `VOICE_HEAD_WEIGHTS`, `VOICE_HEAD_SWITCH`, `VOICE_FRY_SWITCH` in the same file | The weights of head voice, and where head voice and fry switch on and off | Chosen on takes of both sets |
| `SUNG_OWN_WINDOW_S`, `SUNG_OWN_SETTLE_S`, `SUNG_OWN_PULL` in the same file | How Sing learns where a voice stands on its note | Set on one of its singers and VocalSet's odd-numbered ones |
| `SING_BREATH_SPREADS`, `SUNG_BREATH_MIN_IQR`, `SUNG_BREATH_AIR_BINS`, `SUNG_BREATH_CPP_BINS` in the same file | The thresholds and ranges of breathiness | Chosen from readings of both sets |
| `BAND_MIDDLES_DB`, `BAND_TRAVEL_DB` in [voice_match.rs](../crates/ps3300-core/src/voice_match.rs) | The middles and the travel of Match's three bands | Read over both sets |
| `UNVOICED_HF_FLATNESS`, `CPP_TOP_HZ` in [voice.rs](../crates/ps3300-audio/src/voice.rs) | The flatness that tells an unvoiced sound, and the top of the spectrum the cepstral peak is read from | The first was set between readings of its singers, VocalSet and a microphone here. The second was compared on its singers |

The MIT licence covers the code; no recording and no excerpt of GTSinger is in the tree; as far as
GTSinger's licence reaches those numbers, they are offered under its terms.

## egui-wgpu

[`vendor/egui-wgpu`](../vendor/egui-wgpu/README.md) is a copy of
[egui-wgpu](https://github.com/emilk/egui) 0.38.0, by the egui authors, with two settings added
([what changed](development.md#the-windows-colour)). It is offered under MIT or Apache 2.0. The copy
keeps its [Apache 2.0 text](../vendor/egui-wgpu/LICENSE-APACHE).

## The sentences the app can say

The three sentences and the rhyme that come with the app were planned from a source written in this
project: [a program](../scripts/speech_source/README.md) that turns a written score of sounds, lengths and
pitches into a voice. No recorded voice went into it. Its vowel and consonant figures start from two
published tables:

- G. E. Peterson and H. L. Barney, "Control methods used in a study of the vowels", *J. Acoust. Soc.
  Am.* 24 (1952), 175 to 184.
- D. H. Klatt, "Software for a cascade/parallel formant synthesizer", *J. Acoust. Soc. Am.* 67 (1980),
  971 to 995.

The tune of "Row your boat" is by E. O. Lyte, from the Franklin Square Song Collection of the 1880s. The
round of the [showcase clips](showcase.md) uses it too. [Planned speech](planned-speech.md) has the phrases
and their figures.

## Published figures in the code

- **Keys in music.** **Auto key** in Sing finds the key from how often each of the twelve notes is heard.
  The figures, `KEY_PROFILE_MAJOR` and `KEY_PROFILE_MINOR` in
  [policy.rs](../crates/ps3300-core/src/policy.rs), are David Temperley's, counted from the Kostka and Payne
  harmony corpus, as [music21](https://github.com/cuthbertLab/music21) gives them in its
  `analysis/discrete.py`.
- **Vowels.** The vowel averages in [voices.rs](../crates/ps3300-app/src/app/voices.rs) and
  [key_voice.rs](../crates/ps3300-core/src/key_voice.rs) are those of Peterson and Barney's paper of 1952,
  named above.

## Apple's audio driver sample

The design of the [PS-3300 Call driver](../driver/PS3300Call.c) follows Apple's sample code
[Creating an Audio Server Driver Plug-in](https://developer.apple.com/documentation/coreaudio/creating-an-audio-server-driver-plug-in)
(NullAudio.c), and Apple's notice for it is in [THIRD-PARTY-NOTICES](../THIRD-PARTY-NOTICES).

## Rust packages

The other packages the program is built from are listed with their versions in
[`Cargo.lock`](../Cargo.lock), and they are downloaded when you build.
[THIRD-PARTY-NOTICES](../THIRD-PARTY-NOTICES) lists those compiled into the Mac app, each with its
licence and the licence files it brings. 33 of them bring no licence file for their own code. For those
the notices give the licence and the authors that the package itself names, and the general text of MIT
and Apache 2.0.

## Names

Korg and PS-3300 are names of Korg's. They are used here to say what the app works with. Korg did not
make this project and does not endorse it.
