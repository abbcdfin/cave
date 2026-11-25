# Checkpoint

## Current State

- Phases 1–8 and increment 9 (Docker on by default,
  [ADR 0002](../docs/adr/0002-efficiency-first-docker-by-default.md)) are DONE; outcomes
  and verification are in [the plan](plan.md#increments).
- Released [v0.2.0](../CHANGELOG.md#v020--2026-11-10) and
  [v0.3.0](../CHANGELOG.md#v030--2026-11-19); `main` and `origin/main` are at `v0.3.0`.
  Increment 9 is on `dev` under `Unreleased` in `CHANGELOG.md`.
- Onboarded to vibe 0.12.0 (2026-11-25): `pre-push` hook installed, release decisions in
  [ADR 0001](../docs/adr/0001-releases.md).
- No increment is BUILDING. 71 tests (46 unit, 25 boundary) and clippy (`-D warnings`)
  pass on `dev`.

## Next Steps

- Release v0.4.0 per ADR 0001 (needs the user's go-ahead). Before publishing, add vibe's
  pre-publish upgrade check to the README's release steps and run it: build a package from
  a local copy of the release commit, then upgrade the installed version by following only
  `CHANGELOG.md`.
- Publish `cave-git` to the AUR.
- Choose increment 10 from the candidates in `plan.md`.
