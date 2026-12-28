# Sedov

**SEnd Data Over Voice.** Photos, files and messages go from one phone to another as sound: one plays, the other listens. No internet, no pairing, no account, nothing to install.

![Two phones side by side. The left one sends a message and then a photo; the right one shows the photo while it is still arriving.](docs/demo.webp)

*Two copies of the app in one browser. The signal is the real one, passed through simulated air instead of a loudspeaker.*

## Use it

1. Open the site on both phones. After that first visit it is stored on the phone and opens without internet.
2. Tap the circle on both and allow the microphone.
3. Turn both up loud and hold the bottom edges close together: that is where the loudspeakers and microphones are.
4. Write something or add a photo, and press send.

There are three ways to send:

| | |
|---|---|
| **One phone** | The phones talk back and forth, so it is quick and nothing gets lost. |
| **Everyone near** | Any number of phones can listen. Nobody answers, so it takes longer. |
| **Silently** | Only tones above 17.8 kHz, which most adults cannot hear. Slow, and for short distances. |

Photos are made smaller first, and you choose how much: 24 KB is the usual size and still looks good on a phone. The original can be sent too, if you have the time.

## How fast it is

> [!IMPORTANT]
> These numbers come from a simulation, not from real phones: small loudspeakers that distort, uneven microphones, echoing living rooms, unsteady hands, 40 dB of background noise, and clocks that disagree. Real phones will differ from it and from each other.

A 24 KB file, next to [ggwave](https://github.com/ggerganov/ggwave), a well known library for data over sound, in the same 24 simulated rooms:

| Between the phones | Sedov | | ggwave, at its best setting | Sedov is |
|---|---|---|---|---|
| 5 cm | 4.2 s | 5769 bytes/s | 28 bytes/s | 205 times as fast |
| 40 cm | 5.5 s | 4332 bytes/s | 28 bytes/s | 154 times |
| 1 m | 10.7 s | 2235 bytes/s | 28 bytes/s | 79 times |
| 2.5 m | 41.8 s | 575 bytes/s | 16 bytes/s | 35 times |

Sedov's times include finding out how good the connection is, all answers, and everything that had to be sent twice. Larger files make better use of it: 300 KB take 30 s at 5 cm (10 040 bytes/s) and 64 s at 40 cm, measured in 8 rooms. A short message takes 0.7 s at any of these distances.

For ggwave, only the messages that arrived count. The comparison is not entirely fair: ggwave sends 140 bytes at a time in one direction, and it is small enough for a microcontroller, which Sedov is not.

What is sent gets smaller first. Sizes in bytes, on four samples:

| | original | Sedov | brotli | xz | gzip |
|---|---|---|---|---|---|
| Chat message | 303 | **119** | 198 | 320 | 254 |
| JSON | 37 338 | **1045** | 1980 | 2108 | 2310 |
| Rust code | 30 228 | **7714** | 8282 | 8976 | 9370 |
| CSV | 24 745 | **3715** | 5379 | 5660 | 6383 |

You can measure all of this yourself, see [below](#build-and-test).

## What it cannot do

- **It has not been tried on real phones yet.** Everything here was tested in simulated rooms and in desktop browsers built on Chromium, never in Safari or Firefox.
- **Large files take their time.** A megabyte needs about two minutes at 5 cm and four at 40 cm.
- **It is not secret.** Anyone near enough to hear it can record and read it.
- **It is not quiet.** At full volume it sounds like a hiss, unless you send silently.
- **iPhones are slower.** Safari turns the volume down while the microphone is open, so there Sedov closes it whenever it plays.
- **It needs https.** Browsers only let secure pages listen.

## How it works

```mermaid
sequenceDiagram
    participant A as Phone A
    participant B as Phone B
    A->>B: A short, careful start
    B->>A: Got it. Send like this from now on, 135 packets are missing
    A->>B: A long, dense frame, made to fit
    B->>A: 9 are missing, and you can go faster
    A->>B: The rest
    B->>A: Complete
```

- **Dense sound.** 1632 tones between 0.9 and 20 kHz at once, each carrying up to 8 bits every 92 ms (OFDM). The receiver decides which part of the spectrum carries how much.
- **It removes the echo.** In a room the echo of one symbol runs into the next, and that limits the speed more than noise does. Sedov learns the room's echo from every symbol, works out what it must have added, and subtracts it. Once error correction has turned guesses into facts, it goes over the same sound again with better knowledge.
- **It asks for what is missing.** Any packets will do, as long as there are enough of them (a fountain code), so nothing needs to be repeated exactly, and an interrupted transfer goes on where it stopped.
- **It copes with busy phones.** When the audio system drops a few milliseconds, the receiver notices and finds its place again.
- **Photos appear at once.** Every beginning of a photo is a whole picture, only blurrier, so it shows after about a second and a half and sharpens from there.

The modem, the compressor and the picture format are written from scratch in Rust without dependencies, and run as 350 KB of WebAssembly. The app around them is plain TypeScript.

## Command line

The same thing without a browser: files into sounds and back.

```
cargo install --path crates/cli

sedov send notes.txt -o notes.wav
sedov send -m "Meet me at eight" -o message.wav
sedov hear recording.wav
```

## Build and test

You need [Rust](https://rustup.rs) with the `wasm32-unknown-unknown` target and [Node.js](https://nodejs.org) 22.18 or later.

```
rustup target add wasm32-unknown-unknown
cd web
npm install
npm run dev
```

`npm run build` puts the finished site into `web/dist`. It works from any folder of any server that has https. `demo.html` shows two phones on one page, for trying it without a second phone.

| To test | Run |
|---|---|
| The modem, and whole transfers in simulated rooms | `cargo test --release` |
| The built app: two pages hearing each other through Web Audio | `cargo build --release`, then `npm run build` and `npm test` in `web` |
| Speed in simulated rooms | `cargo run --release -p sedov-cli -- bench` |
| ggwave in the same rooms | `cargo build --release`, then `node test/ggwave.ts` in `web` |

## What is where

| | |
|---|---|
| `crates/core/src/phy` | Sound: tones, echo, error correction, choosing the density |
| `crates/core/src/station.rs` | The conversation between two phones |
| `crates/core/src/fountain.rs` | Packets that can stand in for each other |
| `crates/core/src/pack.rs`, `picture.rs` | Making files and photos smaller |
| `crates/core/src/sim.rs` | The simulated rooms and phones |
| `crates/wasm`, `crates/cli` | The core for the browser, and for the command line |
| `web` | The app |

The app uses [uqr](https://github.com/unjs/uqr) (MIT) for its QR code and the typefaces [Mona Sans](https://github.com/github/mona-sans) and [Martian Mono](https://github.com/evilmartians/mono) (OFL 1.1).
