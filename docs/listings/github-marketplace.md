# GitHub Marketplace

loadline is not a GitHub App. What can be listed on the Marketplace is its
setup action, which installs the binary on a runner
(`packaging/setup-action`).

Without any listing the action is already usable from this repository:

```yaml
- uses: <owner>/loadline/packaging/setup-action@v0.2.0
```

A Marketplace listing requires the action's `action.yml` to be at the root of
a public repository of its own. The Release workflow keeps such a repository
in step: with the variable `SETUP_ACTION_REPO=<owner>/setup-loadline` it
copies `action.yml`, its `README.md`, `LICENSE` and `NOTICE` there at every
stable release and creates a release `v<version>` in it.

## What the listing shows

From `action.yml`:

- **Name**: Setup loadline (must be unique on the Marketplace)
- **Description**: "Installs the loadline binary on the runner and adds it to
  the PATH"
- **Icon and colour**: `activity`, blue
- **Author**: The loadline authors

From the form, when publishing:

- **Primary category**: Utilities
- **Secondary category**: Testing
- The README of the action's repository is the listing's body.

## One-time setup

1. Create the public repository `<owner>/setup-loadline`, empty.
2. Create a fine-grained token with contents write access to it only. Store
   it as `SETUP_ACTION_TOKEN` in the `release` environment and set the
   variable `SETUP_ACTION_REPO=<owner>/setup-loadline`.
3. After the next release has filled the repository: open it on GitHub. A
   banner offers to publish the action; or go to its release `v<version>` >
   Edit. Tick **Publish this Action to the GitHub Marketplace**, accept the
   GitHub Marketplace Developer Agreement (once per account), choose the
   categories above, and save.

Step 3 needs a person in a browser: GitHub does not offer an API for
accepting the agreement or for the first publication. Whether later
releases created by the workflow are listed by themselves depends on
GitHub's current behaviour; if a new version does not appear on the listing,
edit that release and tick the box again.

## Requirements GitHub checks

- The repository is public and holds one action, with `action.yml` at its
  root.
- The action's name is not already taken and is not the name of a GitHub
  feature or an existing user or organization.
- The account publishing it has two-factor authentication enabled.
