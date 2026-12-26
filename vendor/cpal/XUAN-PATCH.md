# Local patch of cpal 0.18.2

One change, in `src/host/coreaudio/macos/loopback.rs`: the macOS loopback tap is created
with `initStereoGlobalTapButExcludeProcesses` instead of `initWithProcesses:andDeviceUID:withStream:`.

The device-bound tap only hears audio sent straight to the output device. Discord plays call
audio through Apple's voice-processing device, so the other person in a call was never captured.
A global tap records every app's output.

Remove this folder and the `[patch.crates-io]` entry in the root `Cargo.toml` once cpal offers
a global tap of its own.
