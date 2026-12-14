# Third party notices

## Speech engines

Speech recognition comes from the [cohearme](https://crates.io/crates/cohearme) crate and text to speech from the [speako](https://crates.io/crates/speako) crate (both Apache-2.0), pure Rust implementations of the models below. They vendor no C or C++ libraries.

This repository does not redistribute model weights. On first run cohearme fetches its model from [CohereLabs/cohere-transcribe-2.0-nano](https://huggingface.co/CohereLabs/cohere-transcribe-2.0-nano) into the Hugging Face hub cache (`~/.cache/huggingface/hub`), and speako fetches its files from [rodbiren/kokoro_parakeet_aio_models](https://huggingface.co/rodbiren/kokoro_parakeet_aio_models) into `$XDG_DATA_HOME/speako`.

| Component | Files | License |
|-----------|-------|---------|
| Cohere Transcribe 2.0 nano by Cohere Labs | `model.safetensors`, `tokenizer.json` | Apache-2.0 |
| Kokoro-82M by hexgrad | `kokoro/kokoro.bin`, `kokoro/kokoro.tsv`, `kokoro/vocab.tsv` | Apache-2.0 |
| Kokoro voice packs `af_heart`, `am_michael`, `bf_emma`, from Kokoro-82M | built into the speako crate | Apache-2.0 |
| English G2P data: lexicon, part of speech tagger, unknown word guesser | `hearandspeak/g2p/lexicon.bin`, `kokoro/g2p/tagger.bin`, `kokoro/g2p/guesser.bin` | not stated by speako |

The G2P lexicon is seeded in part from CMUdict and the misaki dictionary. The tagger uses the spaCy `en_core_web_sm` tag set.

## Rust crates

All Rust dependencies are under permissive licenses. Those not under MIT or Apache-2.0 alone:

- curve25519-dalek, subtle: BSD-3-Clause
- matchit: MIT AND BSD-3-Clause
- ring: Apache-2.0 AND ISC
- rustls-webpki, untrusted: ISC
- webpki-roots: CDLA-Permissive-2.0
- unicode-ident: (MIT OR Apache-2.0) AND Unicode-3.0

## Android app

- Inter and JetBrains Mono fonts: SIL Open Font License 1.1, text and copyright in `android/OFL.txt`.
- Icons are Material Symbols by Google: Apache-2.0.
- AndroidX, Jetpack Compose, kotlinx.coroutines and OkHttp: Apache-2.0.
