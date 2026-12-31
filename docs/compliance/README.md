# Compliance pack

The facts about loadline that security, legal and procurement reviews usually ask for, in one place. Each page says what the software does and how the project is run. None of it is legal advice.

| Page | Answers |
| --- | --- |
| [Privacy and data handling](privacy-and-data.md) | What loadline processes, keeps in memory, writes to disk and sends anywhere. Who is responsible for personal data |
| [Export and cryptography](export-and-cryptography.md) | Whether the software contains cryptography |
| [Licensing](licensing.md) | The project's licence, how third-party licences are tracked, SBOMs |
| [Supply chain](supply-chain.md) | How releases are built, and how to verify one |
| [Accessibility and localization](accessibility-and-localization.md) | What the interface is, and which languages it speaks |

Related files at the top of the repository:

| File | Purpose |
| --- | --- |
| [LICENSE](../../LICENSE) | The MIT licence, with the copyright notice |
| [THIRD_PARTY_NOTICES.md](../../THIRD_PARTY_NOTICES.md) | Every third-party component with its version and licence, and the licence texts of what the binary contains |
| [deny.toml](../../deny.toml) | The licence, advisory and source policy that CI enforces on dependencies |
| [SECURITY.md](../../SECURITY.md) | How to report a vulnerability, the security model, how to verify a release |
| [SUPPORT.md](../../SUPPORT.md) | What is supported, and where to ask |
| [GOVERNANCE.md](../../GOVERNANCE.md) | Who decides, versioning and deprecation |
| [CODE_OF_CONDUCT.md](../../CODE_OF_CONDUCT.md) | Contributor Covenant 2.1 |

## What the project does not have

- **No certifications.** There is no SOC 2 report, no ISO 27001 certificate, no FedRAMP authorisation and no PCI DSS or HIPAA assessment. loadline is software that you run on your own infrastructure. The project operates no hosted service, so there is no vendor environment to audit.
- **No data processing agreement.** The maintainers receive no data from installations, so there is nothing for one to cover. See [Privacy and data handling](privacy-and-data.md).
- **No warranty and no service level agreement.** The software is provided as is, as the [licence](../../LICENSE) says. Support is described in [SUPPORT.md](../../SUPPORT.md).
- **No formal export classification.** See [Export and cryptography](export-and-cryptography.md).

## Keeping this pack true

These pages describe the code. A change that makes one of them wrong, such as a new network connection, a new file on disk or a new kind of dependency, updates the page in the same pull request. Two statements are also enforced by CI through `deny.toml`: the list of licences that dependencies may have, and the absence of cryptography crates.
