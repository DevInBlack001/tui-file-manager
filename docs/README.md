# fim Documentation

Index of everything under `docs/`. For installation, usage and configuration,
see the top level [README](../README.md).

## Current

- [architecture.md](architecture.md): module map of `src/`, key handling, the
  transfer path through `ftctl`, the preview pipeline and theme loading.
- [security.md](security.md): what the code does to keep subprocesses, file
  reads and transfers safe, with the source file for each claim.
- [testing.md](testing.md): build, lint and test commands, what the unit
  tests cover, and how to test the UI, `ftctl` and MTP by hand.
- [performance.md](performance.md): idle CPU, memory, latency and flood
  measurements with the method to repeat them.
- [roadmap.md](roadmap.md): what shipped and what is planned.
- [known-gaps.md](known-gaps.md): verified limitations and unfinished areas.
- [terminal-graphics.md](terminal-graphics.md): why image previews are
  written outside ratatui's buffer and why no subprocess may query the
  terminal.

## Historical

These two were written during the original build and are kept as a record.
They are not maintained, so where they and the files above disagree, the
files above are current.

- [build-plan.md](build-plan.md): the original build plan.
- [status.md](status.md): the implementation status snapshot from that build.
