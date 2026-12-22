# Typo IME

English · [日本語](README.ja.md)

Typo IME is an experimental iPhone keyboard that recovers Japanese words from mistyped romaji. Try typing `yoroshikuonehaidmaus`. The first suggestion should be **よろしくおねがいします**. The decoder combines key positions, romaji rules and the Mozc dictionary on the device.

We want to reduce the need to retype a word while leaving correct input alone. How well this works for people with limited hand mobility is an open question.

## Try the decoder

Install Git, rustup, just, Bash, curl and unzip. The project selects Rust 1.93.1. The first run downloads dictionary sources from Mozc and SCOWL and builds local tables.

```sh
git clone https://github.com/Hasunoha-Labo/typo-ime.git
cd typo-ime
just setup
just lexicon english
rust/target/debug/typo-ime decode yoroshikuonehaidmaus
just test
```

Try the same command with `yoroshikuonegaishimasu`. Compare the candidates and look for an asterisk marking an automatic correction. The [Rust decoder](rust/typo-ime/) ranks the candidates. The [command-line interface](rust/typo-ime-cli/) lets you test it without a phone.

## Build the keyboards

On an Apple silicon Mac with Xcode, run `just ios-build` after setup. This builds the app and keyboard extensions for the iOS simulator. The [Swift keyboard](ios/Keyboard/) calls Rust through a [C interface](rust/typo-ime-c/). Running on a physical device requires your own signing configuration.

## What we measured

In the saved development run, the first candidate matched the intended kana reading for 408 of 678 synthetic typos (60.2%). The first three candidates included it in 521 cases (76.8%). None of the 339 correct inputs triggered automatic correction. Two spellings with the same reading count as a match.

These figures describe synthetic inputs derived from 113 sentences. See the [input cases](eval/data/synthetic.jsonl), [saved predictions](eval/parity/python-dev.jsonl) and [breakdown by error count](https://github.com/Hasunoha-Labo/research/tree/main/typo-ime). The tests above exercise the current decoder. The figures come from the saved predictions.

This snapshot is based on `4e558da`. It excludes personal typing logs and the optional Tatoeba corpus and language model. See the [third-party notices](ios/App/Licenses/).
