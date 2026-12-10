# SigmaWriter rebranding

## Checklist

- [x] Apply the OpenW4 icon and name to the stable desktop window and Windows executable resources.
- [x] Update the stable About dialog and README while preserving upstream credits.
- [x] Record the source and license of the imported assets in `ATTRIBUTION.md`.
- [ ] Verify the branded build and About dialog on Windows and Linux.
- [x] Dispatch the inherited CI and Printing workflows on `rebranding`.
- [ ] Pass the dedicated Linux x64, Windows x64, macOS ARM64, and Web validation jobs on GitHub.

## Log

- First branding pass: imported the OpenW4 assets unchanged. Kept the Cargo package names, executable filename, profile paths, installer, update feed, and upstream Nightly identity unchanged.
- Verified all four imported files against the originals by SHA-256 and checked their attribution. Five focused Rust tests cover the window name and the Windows resource path.
- Windows MSVC passed `cargo check --locked -p wordcraft --tests` locally. The inherited [CI](https://github.com/OpenW4/SigmaWriter/actions/runs/48502769730) and [Printing](https://github.com/OpenW4/SigmaWriter/actions/runs/48502782064) runs were dispatched for `a5099853a`.
- Added `sigmawriter-validation.yml` for unsigned desktop archives and a static Web ZIP. The workflow checks desktop About tests and Windows executable metadata, but does not launch a real desktop window or a browser.
- The Linux CI run stopped on the start-screen test: the empty window reported `SigmaWriter` while the test still expected `WordCraft`. Updated the test to assert the stable product name; rerunning CI against the correction remains pending.

## Backlog

- Give SigmaWriter its own profile, OS registration, and update feed before distribution.
- Bring the web entry point and platform installers under the SigmaWriter identity.
- Test the built web distribution in a browser and the packaged desktop builds in real sessions.
- Replace the upstream screenshots with verified SigmaWriter captures.
