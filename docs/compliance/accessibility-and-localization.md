# Accessibility and localization

## What the interface is

loadline is a command-line program and a background process. It has no graphical interface and no web interface. People meet it in four places:

- **The command line.** `loadline run`, `loadline agent`, `loadline status` and `loadline simulate`, with `--help` on each.
- **Log lines.** Plain text on standard error, one event per line, prefixed with `loadline:`; or one JSON object per line with `--log-format json`.
- **Status and metrics.** `loadline status` prints plain-text tables. `loadline status --json` and the admin endpoint's `/status` return JSON. `/metrics` returns the Prometheus text format.
- **The documentation.** Markdown in the repository, and a landing page of static HTML.

## Accessibility

- **Text only.** All output is text. Font, size and contrast are whatever the terminal is set to, and nothing needs a pointing device.
- **No meaning carried by colour.** `loadline status`, `loadline simulate` and the log lines use no colour at all. States are written as words (`ready`, `draining`) and quantities as numbers.
- **Help and usage errors.** `--help` output and argument errors use bold, underline and, for the word `error`, red when they are written to a terminal. The text is complete without the styling. Setting `NO_COLOR=1` removes it, and it is absent whenever output is piped or redirected.
- **`loadline status --watch`** clears the screen and redraws once a second, using two ANSI control sequences. That can be awkward with a screen reader. `loadline status` without `--watch` prints once, and `--json` gives the same information in a form other tools can read.
- **Machine-readable everywhere.** Everything `loadline status` shows is in the JSON document, and the numbers are in `/metrics`, so the information can be consumed by whatever tooling suits the reader.
- **Landing page.** One page of static HTML with no scripts and no resources loaded from elsewhere. It follows the reader's light or dark setting and reduced-motion preference does not apply, as nothing moves.
- **Pictures.** The pictures of terminal output in the documentation each have alternative text and a text transcript next to them (`docs/assets/*.txt`).
- **Not audited.** No part of loadline has been tested with assistive technology or audited against WCAG. The project does not claim conformance and publishes no VPAT.

## Localization

- **English only.** Command-line help, log lines, status output, error messages and the documentation are in English. There are no translations and no mechanism for adding them.
- **No locale dependence.** Output does not change with the locale. Numbers use a point as the decimal separator, times in the status document are Unix timestamps in seconds, and durations are in seconds or milliseconds as labelled.
- **Input formats.** Durations (`250ms`, `2s`, `1m`) and sizes (`512MiB`, `1GiB`) on the command line use English unit suffixes.
- **Proxied traffic is not interpreted.** The proxy forwards bytes. Character encodings and languages in requests and responses pass through unchanged.

Reports about accessibility problems are welcome as [issues](https://github.com/your_github_org/loadline/issues).
