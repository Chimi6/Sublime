# November 2026 audit: full reports

The summary and fix plan are in [../2026-11.md](../2026-11.md). These are the
per-audit reports it was built from, with file:line references and suggested
fixes.

The repro inputs (about 94 MB) are not in the repository. They are attached
as `sublime-audit-2026-11-repro.tar.gz` to the draft GitHub release
`audit-2026-11-repro` (visible to collaborators only). Unpack it and paths
written as `<audit archive root>/repro/...` or `A/repro/...` resolve under the
unpacked folder. `bin/guard.py --secs N --mb N -- cmd` runs a command with a
time and memory cap.
