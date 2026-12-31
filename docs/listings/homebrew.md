# Homebrew

```bash
brew install <owner>/tap/loadline
```

A tap is a repository named `homebrew-tap` under the publishing account. The
Release workflow writes `Formula/loadline.rb` into it at every stable release
(`scripts/homebrew-formula.sh`): the formula downloads the release archive
for the machine (macOS and Linux, Intel and arm64) and checks its SHA-256.
Nothing is compiled.

## What `brew info loadline` shows

- **Description**: "Overload protection and an autoscaling signal for
  services"
- **Homepage**: the repository
- **Licence**: Apache-2.0
- The formula's `test` block runs `loadline --version` and a simulation, so
  `brew test loadline` is a real check that the binary works.

## One-time setup

1. Create a public repository `<owner>/homebrew-tap` with a README saying
   what it is.
2. Create a fine-grained token with contents write access to that repository
   only. Store it as `HOMEBREW_TAP_TOKEN` in the `release` environment and
   set the variable `HOMEBREW_TAP=<owner>/homebrew-tap`.

## Homebrew core

Getting into Homebrew's own repository (`brew install loadline`, no tap) is a
pull request to `Homebrew/homebrew-core` that its maintainers review. They
ask that a project be notable (their guideline is a number of stars, forks
and watchers) and that the formula build from source. It is worth doing once
the project has users; the tap serves until then.
