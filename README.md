# Heyra Bench

Test speech-to-text models by ear and by number: on public clips, in noise, on your own voice
and with your own models. Everything runs on your computer.

Download it for:

- **[Mac](https://github.com/alcun/heyra-bench/releases/latest/download/HeyraBench.dmg)**, Apple Silicon, macOS 13 or later: open it and drag Heyra Bench to Applications.
- **[Windows](https://github.com/alcun/heyra-bench/releases/latest/download/HeyraBench.zip)**, 10 or 11, 64-bit: unzip it and open Heyra Bench.
  Windows warns you, as it isn't signed: choose More info, then Run anyway.
- **[Linux](https://github.com/alcun/heyra-bench/releases/latest/download/HeyraBench.AppImage)**, 64-bit: allow it to run as a program, then open it.

[Results on Heyra's site](https://heyra.alcun.dev/bench).

Some test sets' transcripts can't be passed on, so results for podcasts (GigaSpeech), finance calls
(SPGISpeech) and noise aren't in this repository. Run the bench and you'll have your own.

## The command line

How many words a speech model gets wrong, and how fast, on public test sets and
on your own clips. Models run through sherpa-onnx at the same version Heyra uses,
so the numbers are what you'd get in the app.

```sh
cargo build --release
./target/release/heyra-bench fetch --per-set 100     # about 800 clips into data/
./target/release/heyra-bench run parakeet-v3 ~/Library/Application\ Support/Heyra/models/sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8
./target/release/heyra-bench run bark-3.0-clean path/to/bark-folder
./target/release/heyra-bench report                  # table, and results/report.html
```

**Sets.** An even sample of the Open ASR Leaderboard's English sets (audiobooks,
meetings, earnings calls, podcasts, finance calls, parliament), and
DisfluencySpeech, scored twice: against the word-for-word transcript and against
the one with "um", restarts and repeats taken out.

**Other languages.** German, French, Spanish, Italian, Polish and Ukrainian: 100 clips
each of people reading aloud, from FLEURS (CC BY 4.0). They're always apart from the
English sets, and a model is only run on languages it says it speaks.

```sh
heyra-bench fetch --language de,fr
heyra-bench run parakeet-v3-rebuilt --language de,fr
heyra-bench report --language de,fr
```

Scored by the leaderboard's rules for those languages, ported and tested the same way:
accents count, numbers are compared as words. It has none for Ukrainian, so that gets
the general ones. To add a language, add a line to `core/src/languages.rs`.

**Your own clips.** Put `name.wav` with `name.txt` (what was said) in any folder
under `data/`; it shows as its own column.

**Scoring.** By the Open ASR Leaderboard's own rules, ported from its Python and
tested against it (`core/src/leaderboard.rs`): "um"s dropped, "twenty" and "20"
the same, spellings and split words evened out. All of a set's errors over all its
words, then the plain mean of the sets. The bench's own older count sits beside it as
"own": stricter, with every filler and number having to match. DisfluencySpeech is
only ever scored that way, since fillers are what it's about.

**The full sets.** `fetch --full` gets every clip of the seven public sets the
leaderboard averages today (about 20 GB; `fetch --sizes` lists them), `run --standard
<model>` runs them and `report --standard` scores them. That's as close as you can get
at home, but it isn't a leaderboard score: theirs also averages in two private
sets, and runs on their hardware.

The app does the same from Models, under "The leaderboard's full test sets".

**The examples in the app.** 15 clips and four models' takes of them, so a first launch has something
to hear. They're never scored. To rebuild them, with the quick sample in `data/` and the models at hand:

```sh
cargo run --package bench-core --example starter -- . /tmp/starter
```

**Noise.** `run <model> --noise` puts noise behind 56 of the clips, eight from each kind
of speech, and `report --noise` scores them. The voice is 20, 10, 5, 0 and -5 dB above
the noise: speech measured by ITU-T P.56, which leaves out the silences, noise by its plain
RMS, both at 16 kHz. The noise is other people talking (twelve voices from the other kinds
of speech), a low rumble or white hiss; the last two are made in code. Every model hears the
same samples. Ranges come from drawing the clips again. Results sit in
`results/<model>/noise/`, named by the method's version and the clips, and never touch the
usual averages. The whole method is at the top of `core/src/noise.rs`.

`--pad 0.25` adds a quarter second of silence before each clip, as Underdog's
numbers do. `run` resumes where it stopped.
