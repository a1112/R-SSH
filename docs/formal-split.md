# Repository split — 2026-09-20

Ownership: SSH transport and rssh command.
Validated extraction baseline: `c2c515df0e532271abe32aac63c62b91fc75864d`.

The user authorized the formal repository cutover and publication to
`a1112/R-SSH` and `a1112/R-Term`. Existing Git ancestry is retained; the split
changes the current trees and future ownership, not historical commits.
At the September cutover the optional R-Term adapter consumed an immutable Git
revision from this repository. R-Term subsequently imported that pinned backend
into its own project and removed the Git dependency. It maintains its optional
SSH backend independently. R-SSH owns the standalone CLI and Rust transport
library.

## Rollback and evidence

Before-cutover source: `c96972ad` on `codex/trial-split-gui`.
Previous published R-SSH main: `a24308fc4cab0b6c60aa8722c193f9778b3a898c`.
Local complete source backup: `H:/project/R-SSH-before-split-20260920`.
The remote `archive/pre-split-20260920` branch preserves the source snapshot.
Restore files through a new commit if rollback is needed; do not rewrite shared history.

The extraction and optional-SSH Windows matrices passed before promotion.
Cutover validation receipts are in `H:/project/R-SSH/evidence/formal-split-20260920`.
The Windows CI added at cutover validates the repository boundaries. Protected
cross-platform certification is tracked separately. At cutover, Linux/macOS
native certification and Stage 7 certification were still outstanding.
