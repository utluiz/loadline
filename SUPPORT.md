# Support

loadline is an open-source project. Help is given by maintainers and other users as their time allows. There is no service level agreement, no guaranteed response time and no paid support.

## Where to ask

| You have | Go to |
| --- | --- |
| A question, or an idea to talk through | [GitHub Discussions](https://github.com/your_github_org/loadline/discussions) |
| A bug or a feature request | [GitHub Issues](https://github.com/your_github_org/loadline/issues) |
| A suspected vulnerability | [A private security advisory](https://github.com/your_github_org/loadline/security/advisories/new). See [SECURITY.md](SECURITY.md) |
| A concern about someone's conduct | maintainers@example.invalid. See the [Code of Conduct](CODE_OF_CONDUCT.md) |

Please do not report vulnerabilities in issues or discussions.

## What is supported

- **Versions.** The latest release. loadline is pre-1.0 and fixes are not backported, so the first answer to a problem in an older version is to upgrade.
- **Platforms.** Linux on x86_64 and aarch64 for production. macOS on arm64 and x86_64 for development: it works there, with less exact resource readings (no cgroups). Windows is not supported.
- **Node.js SDK.** Node.js 18 or later.

## A useful report

Say which version you run (`loadline --version`), how loadline is started (`loadline run`, `loadline agent`, or by the SDK) and with which flags, and what you saw against what you expected. The output of `loadline status --json`, taken while the problem is visible, usually answers the first round of questions. Read it before you post it: it contains the service name, process ids, ports, pool names and recent limiter decisions.
