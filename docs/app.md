# Heyra Bench, the app: how the pieces fit

A download from Heyra's site: test speech-to-text models by ear and by number, on
public clips, on your own voice, with your own models.

- `core` (bench-core): engine. Runs models, scores, reads and writes disk. Never touches the UI.
- `cli` (heyra-bench): the command line, a thin wrapper on core.
- `app` (heyra-bench-app): GPUI. `heyra-bench-app worker <args>` is the command line again; the app
  runs models only that way, in a separate process, so a crashing model can't close the window.

## Rules
- Look: `app/src/theme.rs`. Dark graphite, cream words, slate labels. Gold only for what is live or
  the one main action; `WRONG` only for mistakes. Classy and quiet: space over boxes, large type for
  words, mono for numbers. No all-caps labels, no pills or badges, no gradients, no cards inside cards.
- Words on screen: plain, short, sentence case. No em dashes, no Oxford comma. Say what a number means
  ("6.7 words wrong in every 100"), never "WER" without explaining it.
- Every screen needs its empty, busy and failed states. No data must not look broken.
- Motion follows the sound: read `player.position()` each frame (`window.request_animation_frame()`
  while playing only). No timers that drift from the audio.
- Slow work (disk, models, network) never on the UI thread.
- Numbers must be true: never show an estimate as measured, or a sample as the full set.
- Recordings of someone's voice stay on their computer, under `data/my-voice/`, which git ignores.
- The examples inside the program (`core/src/starter.rs`) are for Listen and Blind test while there's
  nothing else, always labelled as examples. They live in their own folder, and `Library.examples` keeps
  them out of every score. Only sets on its licence list; `core/examples/starter.rs` rebuilds the pack.
- The full sets (`core/src/standard.rs`, inside Models) say what they cost before anything downloads. Part of
  a set is never scored, there's no average until all seven are done, and none of it is an official score.
- Moving to another screen from inside one: `bench.update(cx, |_, cx| cx.emit(Go(Screen::Models)))`.
- Shared pieces: `Bench` (library + player) in `app/src/bench.rs`, `core/src/store.rs`, `theme.rs`.
- Other languages (`core/src/languages.rs`) never touch the English numbers: `library.languages` is apart from
  `library.sets`, and `Scores::languages` from `Scores::new`. A model is only run on a language it says it speaks.
- Noise results are in `results/<model>/noise/`, which only `core/src/noise.rs` reads. Change the audio, the clips or the
  order and its `VERSION` goes up. Between two tested levels the screen plays the real mix but shows the nearest tested words.
