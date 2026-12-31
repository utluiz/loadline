<!-- Title: a Conventional Commit such as `fix(proxy): keep the order of x-forwarded-for`. The changelog is generated from it. -->

## What and why

<!-- What this changes and the problem it solves. Link the issue if there is one. -->

## Tests run

<!-- The commands you ran, for example `mise run test:core`, and anything you checked by hand. -->

## Checklist

- [ ] The title follows Conventional Commits (`feat:`, `fix:`, `docs:` and so on, with `!` for a breaking change)
- [ ] New or changed behaviour has a test
- [ ] A change to the control algorithm (`crates/loadline-core`) comes with a simulator scenario or a limiter test
- [ ] Docs and `--help` text are updated where flags, metrics or behaviour changed
- [ ] `mise run ci` passes, or the parts that cover this change do
- [ ] `mise run notices` was run if dependencies changed
