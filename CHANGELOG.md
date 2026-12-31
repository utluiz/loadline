# Changelog

What changed in each release of loadline. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/); versions follow
[Semantic Versioning](https://semver.org/spec/v2.0.0.html). Before 1.0, a
minor version may contain breaking changes, and they are marked as such.

## [0.1.0] - 2026-12-31

### Added

- Loadline, overload protection and an autoscaling signal for services
- Measure a service by its own CPU and by the thread its work runs on
- **examples:** Two consumers that loadline holds, checked in CI
- **sdk:** A JVM SDK, with a Spring Boot example and a Maven Central release

### Fixed

- **sdk:** Bound a fetch loop by its own max until there is a limit
