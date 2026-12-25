# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.4.2](https://github.com/sapphire-turtle/sapphire-tally/compare/sapphire-tally-mcp-v0.4.1...sapphire-tally-mcp-v0.4.2) - 2026-12-25

### Other

- Merge pull request #85 from sapphire-turtle/maintain/sapphire-tally-84-docs
- *(mcp)* ASCII activity titles in the two new tests ([#86](https://github.com/sapphire-turtle/sapphire-tally/pull/86))
- *(mcp)* the empty-means-none clause names target and description, not unit
- *(mcp)* activity_add's target and description docs state the empty-means-none rule
- Merge remote-tracking branch 'origin/main' into pr77-rebase
- *(mcp)* the description/comment remove wording covers whitespace too
- *(mcp)* add's three filter arms use clearable() + flatten too
- *(mcp)* one clearable() helper for the update parse arms; empty unit on add means none

## [0.4.1](https://github.com/sapphire-turtle/sapphire-tally/compare/sapphire-tally-mcp-v0.4.0...sapphire-tally-mcp-v0.4.1) - 2026-12-17

### Fixed

- *(core)* let an activity's unit be cleared, not only set

## [0.4.0](https://github.com/sapphire-turtle/sapphire-tally/compare/sapphire-tally-mcp-v0.3.1...sapphire-tally-mcp-v0.4.0) - 2026-12-06

### Added

- [**breaking**] sync without the Sapphire Bridge

## [0.3.1](https://github.com/sapphire-turtle/sapphire-tally/compare/sapphire-tally-mcp-v0.3.0...sapphire-tally-mcp-v0.3.1) - 2026-11-21

### Other

- update Cargo.toml dependencies

## [0.3.0](https://github.com/sapphire-turtle/sapphire-tally/compare/sapphire-tally-mcp-v0.2.2...sapphire-tally-mcp-v0.3.0) - 2026-11-20

### Breaking

- `stamp_list` and `heatmap` entries carry the activity's title, its target and how the count stands against it (`met`, `under`, `exceeded`); the app API version is 3.

### Added

- Set and clear an activity's target and colour.

### Changed

- A stamp's `timestamp` may leave out the offset: it is then a time in the server's time zone.
- sapphire-framework 0.29, corundum-framework 0.13.

## [0.2.2](https://github.com/sapphire-turtle/sapphire-tally/compare/sapphire-tally-mcp-v0.2.1...sapphire-tally-mcp-v0.2.2) - 2026-11-06

### Changed

- sapphire-framework 0.28 (sapphire-turtle/sapphire-framework#402).

## [0.2.1](https://github.com/sapphire-turtle/sapphire-tally/compare/sapphire-tally-mcp-v0.2.0...sapphire-tally-mcp-v0.2.1) - 2026-11-04

### Other

- update Cargo.toml dependencies

## [0.2.0](https://github.com/sapphire-turtle/sapphire-tally/compare/sapphire-tally-mcp-v0.1.0...sapphire-tally-mcp-v0.2.0) - 2026-11-03

### Other

- *(deps)* [**breaking**] sapphire-framework 0.26

## [0.1.0](https://github.com/sapphire-turtle/sapphire-tally/releases/tag/sapphire-tally-mcp-v0.1.0) - 2026-10-25

### Added

- delete activities and stamps
- store records as Markdown with YAML front matter, and add get/update
- run on sapphire-framework's app server, with workspace sync and shared MCP tools

### Other

- *(license)* license files per component, none at the root
