# npm

Five packages, all published by the Release workflow from
`scripts/npm-packages.mjs`:

| Package | Contains |
|---|---|
| `@loadline/node` | The SDK, and a `loadline` command that runs the binary. What people install |
| `@loadline/linux-x64`, `@loadline/linux-arm64`, `@loadline/darwin-arm64`, `@loadline/darwin-x64` | The binary for one platform. Optional dependencies of the SDK; npm installs the one that matches |

Nothing runs at install time: there is no `postinstall`, and no download
other than npm's own.

## What the package page shows

Everything comes from `sdk/node/package.json` and `sdk/node/README.md`:

- **Description**: "Overload protection for Node.js services: finds the load
  a process can carry, holds it there, and tells the autoscaler how full it
  is"
- **Keywords**: overload, load-shedding, backpressure, concurrency-limit,
  autoscaling, rate-limiting, resilience, koa, express, sqs
- **Repository, homepage, issues**: the GitHub repository
- **Licence**: Apache-2.0
- **Provenance**: packages are published with npm provenance from a public
  repository, so the page shows which commit and workflow built them
- **TypeScript**: types are included (`index.d.ts`), so the page shows the TS
  badge

The platform packages have a short generated README that sends people to
`@loadline/node`.

## One-time setup

1. Create the npm organization that owns the scope (`loadline`, or the scope
   you chose with `mise run identity -- <owner> --npm-scope @scope`). The free
   plan is enough for public packages.
2. Require two-factor authentication for the organization.
3. Create a granular access token: read and write, limited to the
   organization's packages, with an expiry. Store it as `NPM_TOKEN` in the
   repository's `release` environment and set the variable `PUBLISH_NPM=true`.
4. After the first release, add a trusted publisher to each of the five
   packages (Settings > Trusted publisher > GitHub Actions; workflow
   `release.yml`, environment `release`), then delete the token. See
   [releasing](../releasing.md).
