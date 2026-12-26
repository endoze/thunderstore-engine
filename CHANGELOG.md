# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.5.5](https://github.com/endoze/thunderstore-engine/compare/v0.5.4...v0.5.5) - 2026-12-26

### Other

- trim debug info in the dev profile

## [0.5.2](https://github.com/endoze/thunderstore-engine/compare/v0.5.1...v0.5.2) - 2026-11-30

### Added

- *(profile)* install a package from a local zip

## [0.5.1](https://github.com/endoze/thunderstore-engine/compare/v0.5.0...v0.5.1) - 2026-11-18

### Other

- restore the 0.5.0 changelog entry

## [0.5.0](https://github.com/endoze/thunderstore-engine/compare/v0.4.2...v0.5.0) - 2026-11-17

### Fixed

- [**breaking**] upgrade zip to 9 and refresh CI and release tooling

## [0.4.2](https://github.com/endoze/thunderstore-engine/compare/v0.4.1...v0.4.2) - 2026-11-16

### Added

- *(ecosystem)* expose r2modman profile folders

## [0.4.1](https://github.com/endoze/thunderstore-engine/compare/v0.4.0...v0.4.1) - 2026-11-16

### Added

- *(launch)* answer what to paste into steam for a plan

## [0.4.0](https://github.com/endoze/thunderstore-engine/compare/v0.3.0...v0.4.0) - 2026-11-15

### Added

- *(launch)* prepare a launch in one call
- *(profile)* [**breaking**] harden profile operations and report their progress
- *(query)* add package queries that run without io
- *(client)* read the cached index and fetch readmes
- *(error)* [**breaking**] type common refusals and make Error Clone
- add io and test-support features

### Other

- *(query)* search a flat index and skip packages by scan

## [0.3.0](https://github.com/endoze/thunderstore-engine/compare/v0.2.0...v0.3.0) - 2026-10-13

### Added

- *(portability)* [**breaking**] import each mod at its exported version
- *(resolve)* [**breaking**] install the exact version an Owner-Name-Version request names

### Fixed

- *(portability)* [**breaking**] report why a pinned import failed

### Other

- *(resolve)* clarify how pins interact with dependency versions

## [0.2.0](https://github.com/endoze/thunderstore-engine/compare/v0.1.1...v0.2.0) - 2026-10-06

### Added

- *(portability)* [**breaking**] report mods an import or adoption skipped as unchanged

## [0.1.1](https://github.com/endoze/thunderstore-engine/compare/v0.1.0...v0.1.1) - 2026-10-06

### Fixed

- *(install)* match r2modman's install routing and reinstall behavior
- *(launch)* resolve the Steam executable instead of a bare "steam"
