# Governance

loadline is led by its maintainers.

## Maintainers

Maintainers are the people with write access to the repository, listed in [.github/CODEOWNERS](.github/CODEOWNERS). They review and merge pull requests, triage issues, handle security reports and cut releases.

## How decisions are made

- Decisions are made in the open on GitHub, in issues, pull requests and discussions. Security reports are the exception: they stay private until they are disclosed, as [SECURITY.md](SECURITY.md) describes.
- A change is accepted when a maintainer approves the pull request and CI passes.
- Changes that users will feel (command-line flags, metric names, the SDK's API, the wire protocol, the defaults of the control algorithm) start as an issue or a discussion, so that there is a record of why.
- Maintainers aim for agreement. Where there is none, the maintainers have the final say.

## Becoming a maintainer

There is no application. Contributors who keep making good contributions over time, in code, review, triage or documentation, and who work well with others, are invited by the existing maintainers.

## Versioning

loadline follows [Semantic Versioning](https://semver.org/). The agent, the Node.js SDK and the npm packages that carry the binary are released together under one version number.

The project is pre-1.0. Until 1.0:

- A minor release (0.x.0) may contain breaking changes.
- A patch release (0.x.y) is meant to contain fixes only.
- Breaking changes are marked in the changelog.

## Deprecation

Once 1.0 is out, nothing is removed without notice. A flag, metric, API or behaviour is first deprecated in a minor release, with a note in the changelog and, where it can be done, a warning at run time. It stays for at least that one minor release and is removed no earlier than the next major release.

Before 1.0 there is no such guarantee: something can be removed in a minor release, with a changelog entry.

## SDK wire protocol

The protocol between SDKs and the agent on the Unix socket has its own version number, separate from the release version. The current version is 1. The agent announces it in the first message it sends on a connection (`"v": 1`). An incompatible change to the protocol increments that number.
