# Changelog

Release history for pitchfork. For installation and current usage, see the
[documentation](https://pitchfork.jdx.dev).

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [2.43.0](https://github.com/jdx/pitchfork/compare/v2.42.0...v2.43.0) - 2027-01-01

### Added

- *(proxy)* add advertised_port to leave the redirected port out of URLs ([#1335](https://github.com/jdx/pitchfork/pull/1335))
- *(config)* support mise's hash, format and other pure filters in templates ([#1330](https://github.com/jdx/pitchfork/pull/1330))

### Fixed

- *(deps)* update rust crate clx to v4 ([#1339](https://github.com/jdx/pitchfork/pull/1339))

### Other

- *(deps)* update rust crate demand to v2.4.5 ([#1338](https://github.com/jdx/pitchfork/pull/1338))
- remove Entire's Brain from the agent setup ([#1337](https://github.com/jdx/pitchfork/pull/1337))
- update facteur to v0.1.0 ([#1336](https://github.com/jdx/pitchfork/pull/1336))
- mail when a docs deploy fails ([#1334](https://github.com/jdx/pitchfork/pull/1334))
- *(agents)* make .claude/skills a link to .agents/skills ([#1332](https://github.com/jdx/pitchfork/pull/1332))
- *(release)* sign in to Claude without a stored API key ([#1331](https://github.com/jdx/pitchfork/pull/1331))
- *(deps)* update usage to v8 ([#1327](https://github.com/jdx/pitchfork/pull/1327))
- *(deps)* update xx to v3 ([#1325](https://github.com/jdx/pitchfork/pull/1325))
- migrate from miette to jdx-err ([#1323](https://github.com/jdx/pitchfork/pull/1323))

## [2.42.0](https://github.com/jdx/pitchfork/compare/v2.41.0...v2.42.0) - 2026-12-29

### Added

- *(client)* add a library to reserve from the shared CPU and memory budget ([#1322](https://github.com/jdx/pitchfork/pull/1322))
- *(budget)* share one CPU and memory budget between all accounts ([#1320](https://github.com/jdx/pitchfork/pull/1320))
- *(proxy)* route one hostname to several daemons by path ([#1318](https://github.com/jdx/pitchfork/pull/1318))
- *(cd)* require pitchfork trust before a project's daemons start on entry ([#1302](https://github.com/jdx/pitchfork/pull/1302))

### Fixed

- *(start)* return once daemons are ready instead of hanging on macOS ([#1309](https://github.com/jdx/pitchfork/pull/1309))
- *(start)* stop reporting a free ready_port as in use on macOS ([#1308](https://github.com/jdx/pitchfork/pull/1308))
- *(web)* only answer to known hostnames and same-origin changes ([#1301](https://github.com/jdx/pitchfork/pull/1301))

### Other

- *(deps)* lock file maintenance ([#1321](https://github.com/jdx/pitchfork/pull/1321))
- *(deps)* lock file maintenance ([#1319](https://github.com/jdx/pitchfork/pull/1319))
- *(deps)* lock file maintenance ([#1317](https://github.com/jdx/pitchfork/pull/1317))
- *(deps)* lock file maintenance ([#1314](https://github.com/jdx/pitchfork/pull/1314))
- *(deps)* update rust crate usage_rs to v7.8.0 ([#1310](https://github.com/jdx/pitchfork/pull/1310))
- *(deps)* update rust crate demand to v2.4.4 ([#1304](https://github.com/jdx/pitchfork/pull/1304))

## [2.41.0](https://github.com/jdx/pitchfork/compare/v2.40.0...v2.41.0) - 2026-12-22

### Added

- *(config)* share one project label across directories with --shared ([#1294](https://github.com/jdx/pitchfork/pull/1294))
- *(proxy)* let a daemon receive its routed hostname as Host ([#1293](https://github.com/jdx/pitchfork/pull/1293))

### Fixed

- *(proxy)* give a labelled subdirectory its own project hostnames ([#1295](https://github.com/jdx/pitchfork/pull/1295))
- *(config)* let a detached namespace move to a parent directory ([#1296](https://github.com/jdx/pitchfork/pull/1296))
- *(deps)* update rust crates ([#1290](https://github.com/jdx/pitchfork/pull/1290))

### Other

- *(deps)* lock file maintenance ([#1297](https://github.com/jdx/pitchfork/pull/1297))
- *(deps)* lock file maintenance ([#1291](https://github.com/jdx/pitchfork/pull/1291))
- *(deps)* update rust crate usage_rs to v7.7.0 ([#1289](https://github.com/jdx/pitchfork/pull/1289))

## [2.40.0](https://github.com/jdx/pitchfork/compare/v2.39.0...v2.40.0) - 2026-12-19

### Added

- *(tui)* show live resource reservations and waiting commands ([#1275](https://github.com/jdx/pitchfork/pull/1275))
- *(supervisor)* share a CPU and memory budget across daemons and pitchfork exec ([#1269](https://github.com/jdx/pitchfork/pull/1269))

### Fixed

- *(supervisor)* reclaim logs.db disk space after retention pruning ([#1278](https://github.com/jdx/pitchfork/pull/1278))
- *(tui)* rename Error column to Details ([#1279](https://github.com/jdx/pitchfork/pull/1279))

### Other

- *(deps)* update rust crate usage_rs to v7.6.1 ([#1281](https://github.com/jdx/pitchfork/pull/1281))
- *(deps)* update rust crate clx to v3.0.7 ([#1276](https://github.com/jdx/pitchfork/pull/1276))

## [2.39.0](https://github.com/jdx/pitchfork/compare/v2.38.0...v2.39.0) - 2026-12-15

### Added

- *(config)* move the namespace registry from config.toml to registry.toml ([#1228](https://github.com/jdx/pitchfork/pull/1228))
- *(start)* add --if-changed to restart daemons that are out of date ([#1231](https://github.com/jdx/pitchfork/pull/1231))
- *(config)* add worktree_namespace to tell apart same-named git worktrees ([#1219](https://github.com/jdx/pitchfork/pull/1219))
- *(config)* add proxy = "@" and primary_label for proxy hostnames ([#1222](https://github.com/jdx/pitchfork/pull/1222))
- *(tui)* add a compact layout for short terminal panes ([#1220](https://github.com/jdx/pitchfork/pull/1220))

### Fixed

- *(supervisor)* stop using deprecated rustls config builders ([#1237](https://github.com/jdx/pitchfork/pull/1237))
- *(supervisor)* match watch patterns that use ~ or .. ([#1227](https://github.com/jdx/pitchfork/pull/1227))
- *(supervisor)* keep status reported during daemon startup ([#1217](https://github.com/jdx/pitchfork/pull/1217))
- *(supervisor)* detect mise installed at /usr/bin/mise ([#1226](https://github.com/jdx/pitchfork/pull/1226))
- *(supervisor)* find mise tools in ready_cmd, health_cmd and hooks ([#1221](https://github.com/jdx/pitchfork/pull/1221))
- *(proxy)* keep proxy-port URLs working after macOS proxy setup ([#1218](https://github.com/jdx/pitchfork/pull/1218))

### Other

- *(deps)* lock file maintenance ([#1259](https://github.com/jdx/pitchfork/pull/1259))
- *(deps)* lock file maintenance ([#1249](https://github.com/jdx/pitchfork/pull/1249))
- *(deps)* lock file maintenance ([#1243](https://github.com/jdx/pitchfork/pull/1243))
- *(deps)* lock file maintenance ([#1240](https://github.com/jdx/pitchfork/pull/1240))
- *(deps)* lock file maintenance ([#1236](https://github.com/jdx/pitchfork/pull/1236))
- *(deps)* update rust crate xx to v2.7.1 ([#1230](https://github.com/jdx/pitchfork/pull/1230))
- *(deps)* update rust crate usage_rs to v7.6.0 ([#1212](https://github.com/jdx/pitchfork/pull/1212))

## [2.38.0](https://github.com/jdx/pitchfork/compare/v2.37.0...v2.38.0) - 2026-12-07

### Added

- *(proxy)* give daemons in a subdirectory config proxy hostnames ([#1203](https://github.com/jdx/pitchfork/pull/1203))
- *(proxy)* let a committed worktree_label template name each worktree ([#1190](https://github.com/jdx/pitchfork/pull/1190))

### Fixed

- *(deps)* update rust crates to 0.101 ([#1207](https://github.com/jdx/pitchfork/pull/1207))
- *(proxy)* stop advertising a daemon hostname that a worktree label takes ([#1204](https://github.com/jdx/pitchfork/pull/1204))
- *(boot)* stop a crash from leaving a truncated launchd plist on macOS ([#1201](https://github.com/jdx/pitchfork/pull/1201))
- *(proxy)* accept dotted slugs in proxy add ([#1196](https://github.com/jdx/pitchfork/pull/1196))
- *(supervisor)* report why a ready_cmd keeps failing ([#1194](https://github.com/jdx/pitchfork/pull/1194))
- *(supervisor)* stop launchd from throttling the supervisor and its daemons ([#1193](https://github.com/jdx/pitchfork/pull/1193))

### Other

- *(deps)* lock file maintenance ([#1206](https://github.com/jdx/pitchfork/pull/1206))
- *(deps)* keep the ring TLS provider building with rustls 0.23.48 ([#1208](https://github.com/jdx/pitchfork/pull/1208))
- *(deps)* update rust crate xx to v2.7.0 ([#1185](https://github.com/jdx/pitchfork/pull/1185))
- *(deps)* lock file maintenance ([#1184](https://github.com/jdx/pitchfork/pull/1184))

## [2.37.0](https://github.com/jdx/pitchfork/compare/v2.36.0...v2.37.0) - 2026-11-30

### Added

- *(config)* add per-daemon proxy_auto_start to override proxy.auto_start ([#1163](https://github.com/jdx/pitchfork/pull/1163))
- *(config)* define reusable daemon templates with numbered or named instances ([#1155](https://github.com/jdx/pitchfork/pull/1155))
- *(config)* add port bump step for daemons limited to spaced ports ([#1154](https://github.com/jdx/pitchfork/pull/1154))

### Fixed

- *(deps)* update rust crates ([#1171](https://github.com/jdx/pitchfork/pull/1171))
- *(deps)* drop reqwest's removed rustls-native-certs feature ([#1177](https://github.com/jdx/pitchfork/pull/1177))
- *(deps)* update notify to v9 and notify-debouncer-full to v0.8 ([#1174](https://github.com/jdx/pitchfork/pull/1174))
- *(config)* give each git worktree its own namespace for subdirectory configs ([#1168](https://github.com/jdx/pitchfork/pull/1168))
- *(deps)* update rust crates ([#1150](https://github.com/jdx/pitchfork/pull/1150))

### Other

- *(deps)* lock file maintenance ([#1182](https://github.com/jdx/pitchfork/pull/1182))
- *(deps)* lock file maintenance ([#1180](https://github.com/jdx/pitchfork/pull/1180))
- *(deps)* lock file maintenance ([#1179](https://github.com/jdx/pitchfork/pull/1179))
- *(deps)* lock file maintenance ([#1178](https://github.com/jdx/pitchfork/pull/1178))
- *(deps)* lock file maintenance ([#1173](https://github.com/jdx/pitchfork/pull/1173))
- *(deps)* update rust crate xx to v2.6.4 ([#1158](https://github.com/jdx/pitchfork/pull/1158))
- *(deps)* lock file maintenance ([#1160](https://github.com/jdx/pitchfork/pull/1160))
- *(deps)* lock file maintenance ([#1157](https://github.com/jdx/pitchfork/pull/1157))
- *(deps)* lock file maintenance ([#1151](https://github.com/jdx/pitchfork/pull/1151))

## [2.36.0](https://github.com/jdx/pitchfork/compare/v2.35.0...v2.36.0) - 2026-11-21

### Added

- *(config)* declare a daemon url for templates when the proxy doesn't serve it ([#1146](https://github.com/jdx/pitchfork/pull/1146))
- *(config)* name a dependency for templates with depends `as` ([#1144](https://github.com/jdx/pitchfork/pull/1144))
- *(proxy)* forward a slug under its public URL ([#1141](https://github.com/jdx/pitchfork/pull/1141))

### Fixed

- *(deps)* update rust crates ([#1134](https://github.com/jdx/pitchfork/pull/1134))

### Other

- *(deps)* lock file maintenance ([#1135](https://github.com/jdx/pitchfork/pull/1135))
- *(supervisor)* fix flaky Windows port-conflict test ([#1136](https://github.com/jdx/pitchfork/pull/1136))
- *(deps)* update rust crate usage_rs to v7.4.0 ([#1138](https://github.com/jdx/pitchfork/pull/1138))

## [2.35.0](https://github.com/jdx/pitchfork/compare/v2.34.0...v2.35.0) - 2026-11-14

### Added

- *(supervisor)* show daemon-reported status from OSC 7501 in list, status, TUI and web UI ([#1125](https://github.com/jdx/pitchfork/pull/1125))

### Fixed

- *(cli)* avoid worker startup for output generators ([#1130](https://github.com/jdx/pitchfork/pull/1130))
- *(start)* print plain progress lines when stderr is not a terminal ([#1127](https://github.com/jdx/pitchfork/pull/1127))
- *(stop)* confirm before stop --all stops daemons outside the project ([#1123](https://github.com/jdx/pitchfork/pull/1123))

### Other

- *(deps)* lock file maintenance ([#1121](https://github.com/jdx/pitchfork/pull/1121))
- *(deps)* lock file maintenance ([#1116](https://github.com/jdx/pitchfork/pull/1116))

## [2.34.0](https://github.com/jdx/pitchfork/compare/v2.33.1...v2.34.0) - 2026-11-09

### Added

- *(web)* serve the web UI over HTTPS with web.tls_cert and web.tls_key ([#1104](https://github.com/jdx/pitchfork/pull/1104))
- *(completion)* install shell completions with pitchfork completion --install ([#1105](https://github.com/jdx/pitchfork/pull/1105))

### Fixed

- *(start)* reserve resolved ports so concurrent starts don't get the same port ([#1114](https://github.com/jdx/pitchfork/pull/1114))
- *(deps)* update rust crates ([#1110](https://github.com/jdx/pitchfork/pull/1110))
- *(start)* wait for readiness across concurrent starts and retries ([#1108](https://github.com/jdx/pitchfork/pull/1108))

### Other

- *(deps)* lock file maintenance ([#1115](https://github.com/jdx/pitchfork/pull/1115))
- *(deps)* lock file maintenance ([#1112](https://github.com/jdx/pitchfork/pull/1112))
- *(deps)* update rust crate usage_rs to v7.3.0 ([#1106](https://github.com/jdx/pitchfork/pull/1106))
- *(deps)* update rust crate usage_rs to v7.2.0 ([#1101](https://github.com/jdx/pitchfork/pull/1101))

## [2.33.1](https://github.com/jdx/pitchfork/compare/v2.33.0...v2.33.1) - 2026-11-03

### Fixed

- *(deps)* update rust crates ([#1090](https://github.com/jdx/pitchfork/pull/1090))

### Other

- *(deps)* lock file maintenance ([#1098](https://github.com/jdx/pitchfork/pull/1098))
- *(deps)* lock file maintenance ([#1094](https://github.com/jdx/pitchfork/pull/1094))
- *(deps)* lock file maintenance ([#1093](https://github.com/jdx/pitchfork/pull/1093))
- *(deps)* lock file maintenance ([#1092](https://github.com/jdx/pitchfork/pull/1092))
- *(deps)* update rust crate usage_rs to v7.1.5 ([#1087](https://github.com/jdx/pitchfork/pull/1087))

## [2.33.0](https://github.com/jdx/pitchfork/compare/v2.32.4...v2.33.0) - 2026-10-31

### Added

- *(tui)* add color themes that adapt to light and dark terminals ([#1082](https://github.com/jdx/pitchfork/pull/1082))

### Fixed

- *(supervisor)* fix race between port checks and spawns on Linux ([#1086](https://github.com/jdx/pitchfork/pull/1086))

### Other

- *(deps)* update rust crate usage_rs to v7.1.4 ([#1083](https://github.com/jdx/pitchfork/pull/1083))

## [2.32.4](https://github.com/jdx/pitchfork/compare/v2.32.3...v2.32.4) - 2026-10-28

### Fixed

- preserve Windows command quoting and boot paths ([#1045](https://github.com/jdx/pitchfork/pull/1045))
- *(deps)* update rust crates ([#1072](https://github.com/jdx/pitchfork/pull/1072))

### Other

- *(deps)* lock file maintenance ([#1081](https://github.com/jdx/pitchfork/pull/1081))
- *(deps)* lock file maintenance ([#1080](https://github.com/jdx/pitchfork/pull/1080))
- *(deps)* lock file maintenance ([#1077](https://github.com/jdx/pitchfork/pull/1077))
- *(deps)* lock file maintenance ([#1073](https://github.com/jdx/pitchfork/pull/1073))
- *(deps)* update rust crate usage_rs to v7.1.3 ([#1074](https://github.com/jdx/pitchfork/pull/1074))

## [2.32.3](https://github.com/jdx/pitchfork/compare/v2.32.2...v2.32.3) - 2026-10-26

### Fixed

- *(supervisor)* keep inherited descriptors out of spawned children ([#1068](https://github.com/jdx/pitchfork/pull/1068))

### Other

- *(deps)* update rust crate usage_rs to v7.1.2 ([#1069](https://github.com/jdx/pitchfork/pull/1069))
- *(deps)* update rust crate clx to v3.0.5 ([#1065](https://github.com/jdx/pitchfork/pull/1065))

## [2.32.2](https://github.com/jdx/pitchfork/compare/v2.32.1...v2.32.2) - 2026-10-22

### Fixed

- *(start)* show the ready-check spinner only after a short delay ([#1062](https://github.com/jdx/pitchfork/pull/1062))

### Other

- *(deps)* update rust crate usage_rs to v7.1.1 ([#1064](https://github.com/jdx/pitchfork/pull/1064))

## [2.32.1](https://github.com/jdx/pitchfork/compare/v2.32.0...v2.32.1) - 2026-10-20

### Fixed

- *(deps)* update webpki-root-certs and rustls-webpki for eMudhra CA revocation ([#1060](https://github.com/jdx/pitchfork/pull/1060))

### Other

- *(deps)* update rust crate usage_rs to v7.1.0 ([#1059](https://github.com/jdx/pitchfork/pull/1059))
- *(deps)* lock file maintenance ([#1056](https://github.com/jdx/pitchfork/pull/1056))
- *(deps)* lock file maintenance ([#1054](https://github.com/jdx/pitchfork/pull/1054))

## [2.32.0](https://github.com/jdx/pitchfork/compare/v2.31.0...v2.32.0) - 2026-10-17

### Added

- *(mcp)* add --local to expose only the current project's daemons ([#1049](https://github.com/jdx/pitchfork/pull/1049))
- *(proxy)* add proxy_protocol = "h2c" to forward gRPC daemons over HTTP/2 ([#1048](https://github.com/jdx/pitchfork/pull/1048))

### Other

- *(deps)* update jdx crates ([#1053](https://github.com/jdx/pitchfork/pull/1053))
- *(deps)* update rust crate xx to v2.6.3 ([#1052](https://github.com/jdx/pitchfork/pull/1052))

## [2.31.0](https://github.com/jdx/pitchfork/compare/v2.30.1...v2.31.0) - 2026-10-14

### Added

- *(config)* let groups include other groups ([#1037](https://github.com/jdx/pitchfork/pull/1037))
- *(config)* add env_file to load daemon env from dotenv files ([#1031](https://github.com/jdx/pitchfork/pull/1031))

### Fixed

- *(deps)* update rust crate usage-rs to v7 ([#1026](https://github.com/jdx/pitchfork/pull/1026))

### Other

- *(deps)* update rust crate usage_rs to v7.0.1 ([#1041](https://github.com/jdx/pitchfork/pull/1041))
- *(deps)* lock file maintenance ([#1032](https://github.com/jdx/pitchfork/pull/1032))

## [2.30.1](https://github.com/jdx/pitchfork/compare/v2.30.0...v2.30.1) - 2026-10-07

### Fixed

- *(clean)* prune stale namespaces, slugs and config files of deleted directories ([#1021](https://github.com/jdx/pitchfork/pull/1021))
- *(supervisor)* detach the background supervisor from the caller's terminal session ([#1022](https://github.com/jdx/pitchfork/pull/1022))
- *(supervisor)* name where a port is taken when a daemon cannot start on it ([#1017](https://github.com/jdx/pitchfork/pull/1017))

### Other

- *(deps)* update rust crate demand to v2.4.0 ([#1020](https://github.com/jdx/pitchfork/pull/1020))

## [2.30.0](https://github.com/jdx/pitchfork/compare/v2.29.0...v2.30.0) - 2026-10-07

### Added

- *(config)* accept an argv array for health_cmd to probe without a shell ([#1015](https://github.com/jdx/pitchfork/pull/1015))
- *(config)* accept an argv array for ready_cmd to probe without a shell ([#1012](https://github.com/jdx/pitchfork/pull/1012))
- *(template)* defer run templates with unknown variables to mise x ([#966](https://github.com/jdx/pitchfork/pull/966))

### Fixed

- *(supervisor)* run a quoted program path under PowerShell ([#1016](https://github.com/jdx/pitchfork/pull/1016))
- *(boot)* keep a KeepAlive set on the macOS boot plist ([#1014](https://github.com/jdx/pitchfork/pull/1014))
- *(proxy)* honor a label registered from a linked worktree ([#1011](https://github.com/jdx/pitchfork/pull/1011))
- *(supervisor)* restart the macOS boot supervisor after a crash ([#1009](https://github.com/jdx/pitchfork/pull/1009))
- *(supervisor)* stop starting Windows daemons suspended ([#997](https://github.com/jdx/pitchfork/pull/997))
- *(supervisor)* build on musl by passing TIOCSCTTY as ioctl's own request type ([#1002](https://github.com/jdx/pitchfork/pull/1002))
- *(deps)* update rust crates ([#998](https://github.com/jdx/pitchfork/pull/998))
- *(stop)* order stops by the dependencies daemons were started with ([#986](https://github.com/jdx/pitchfork/pull/986))
- *(logs)* show the last N entries matching --jq with -n ([#985](https://github.com/jdx/pitchfork/pull/985))
- *(wait)* follow daemons through file-watch restarts with a new restarting status ([#992](https://github.com/jdx/pitchfork/pull/992))
- *(config)* write a new pitchfork.local.toml in the namespace pitchfork.toml declares ([#984](https://github.com/jdx/pitchfork/pull/984))
- *(stop)* succeed with a warning when the supervisor is not running ([#991](https://github.com/jdx/pitchfork/pull/991))
- *(supervisor)* stop a Windows daemon's whole process tree with a job object ([#980](https://github.com/jdx/pitchfork/pull/980))
- *(hooks)* find the project of an adopted or retried daemon recorded without one ([#983](https://github.com/jdx/pitchfork/pull/983))
- *(hooks)* read a daemon's hooks from its project when dir points elsewhere ([#981](https://github.com/jdx/pitchfork/pull/981))
- *(logs)* keep a logfmt value's text unless it is plainly a number ([#978](https://github.com/jdx/pitchfork/pull/978))
- *(wait)* keep waiting while a failed daemon still has retries left ([#979](https://github.com/jdx/pitchfork/pull/979))
- *(proxy)* don't show a nested project's daemon the URL of a same-named root daemon ([#977](https://github.com/jdx/pitchfork/pull/977))
- *(supervisor)* stop every daemon before the supervisor exits ([#973](https://github.com/jdx/pitchfork/pull/973))
- *(watch)* treat glob characters in the project directory literally ([#974](https://github.com/jdx/pitchfork/pull/974))
- *(config)* stop warning about the deprecated port fields pitchfork writes itself ([#976](https://github.com/jdx/pitchfork/pull/976))
- *(config)* stop warning about the deprecated port fields pitchfork writes itself ([#970](https://github.com/jdx/pitchfork/pull/970))
- *(config)* take a project's mise_bin only from its own files, and document how it resolves ([#972](https://github.com/jdx/pitchfork/pull/972))
- *(cron)* give each scheduled run its full retries ([#969](https://github.com/jdx/pitchfork/pull/969))
- *(supervisor)* use a project's mise_bin for mise = true daemons ([#968](https://github.com/jdx/pitchfork/pull/968))
- *(supervisor)* stop applying a setting removed from the config on the next start ([#967](https://github.com/jdx/pitchfork/pull/967))
- *(start)* start a stopped ad-hoc daemon again from its saved command ([#945](https://github.com/jdx/pitchfork/pull/945))
- *(supervisor)* don't start a disabled daemon from cron, retries or boot_start ([#948](https://github.com/jdx/pitchfork/pull/948))
- *(restart)* keep an ad-hoc daemon's ready check, port and retry on restart ([#943](https://github.com/jdx/pitchfork/pull/943))
- *(supervisor)* stop autostopping a daemon once auto = stop is removed ([#964](https://github.com/jdx/pitchfork/pull/964))
- *(cron)* don't put a config schedule on an ad-hoc run of the same id ([#935](https://github.com/jdx/pitchfork/pull/935))
- *(config)* resolve a daemon name to the local daemon before another project's slug ([#962](https://github.com/jdx/pitchfork/pull/962))
- *(deps)* declare the MSRV the dependencies need ([#960](https://github.com/jdx/pitchfork/pull/960))
- *(stop)* stop a daemon with a very large stop_signal timeout without panicking ([#938](https://github.com/jdx/pitchfork/pull/938))

### Other

- *(deps)* update rust crate clx to v3.0.4 ([#1013](https://github.com/jdx/pitchfork/pull/1013))
- *(config)* make the all-namespaces config read async ([#1008](https://github.com/jdx/pitchfork/pull/1008))
- *(deps)* update rust crate usage_rs to v6.12.1 ([#1004](https://github.com/jdx/pitchfork/pull/1004))
- *(cron)* read config for cron registration on a blocking worker ([#987](https://github.com/jdx/pitchfork/pull/987))
- *(deps)* lock file maintenance ([#994](https://github.com/jdx/pitchfork/pull/994))
- *(proxy)* stop the DNS test port helper failing on Windows port exclusions ([#982](https://github.com/jdx/pitchfork/pull/982))
- *(supervisor)* build the TLS settings for ready and health checks once ([#946](https://github.com/jdx/pitchfork/pull/946))
- end miette bail! calls with a semicolon so clippy passes on Rust 1.99 ([#963](https://github.com/jdx/pitchfork/pull/963))

## [2.29.0](https://github.com/jdx/pitchfork/compare/v2.28.0...v2.29.0) - 2026-09-29

### Added

- *(boot)* keep stable executable paths in boot registrations ([#940](https://github.com/jdx/pitchfork/pull/940))

### Fixed

- *(supervisor)* send Ctrl+C on Windows for stop_signal = "SIGINT" ([#931](https://github.com/jdx/pitchfork/pull/931))
- *(proxy)* let a registration name its project hostname label ([#956](https://github.com/jdx/pitchfork/pull/956))
- *(supervisor)* explain when the state directory is too long for the socket ([#955](https://github.com/jdx/pitchfork/pull/955))
- *(ipc)* remove the broken MessagePack mode selected by IPC_JSON=false ([#930](https://github.com/jdx/pitchfork/pull/930))

### Other

- *(deps)* update rust crate clx to v3.0.3 ([#952](https://github.com/jdx/pitchfork/pull/952))
- let cargo build succeed before the web UI is built ([#951](https://github.com/jdx/pitchfork/pull/951))
- *(deps)* update rust crate usage_rs to v6.12.0 ([#947](https://github.com/jdx/pitchfork/pull/947))
- *(proxy)* stop DNS responder tests failing on Windows port exclusions ([#926](https://github.com/jdx/pitchfork/pull/926))

## [2.28.0](https://github.com/jdx/pitchfork/compare/v2.27.0...v2.28.0) - 2026-09-27

### Added

- *(config)* accept an argv array for run to start a daemon without a shell ([#918](https://github.com/jdx/pitchfork/pull/918))
- *(status)* show the last cron start and next scheduled time ([#902](https://github.com/jdx/pitchfork/pull/902))

### Fixed

- *(supervisor)* keep logging pty daemons after output that is not UTF-8 ([#929](https://github.com/jdx/pitchfork/pull/929))
- *(cron)* apply config changes to the schedule of a started daemon ([#928](https://github.com/jdx/pitchfork/pull/928))
- *(supervisor)* render templates and top-level env for boot and config-only cron daemons ([#923](https://github.com/jdx/pitchfork/pull/923))
- *(supervisor)* find mise.exe on PATH on Windows so mise = true works ([#922](https://github.com/jdx/pitchfork/pull/922))
- *(supervisor)* keep double quotes in run scripts under cmd.exe on Windows ([#920](https://github.com/jdx/pitchfork/pull/920))
- *(supervisor)* stop file watching from spinning on large trees ([#921](https://github.com/jdx/pitchfork/pull/921))
- *(logs)* decode non-UTF-8 daemon output with the Windows console code page ([#916](https://github.com/jdx/pitchfork/pull/916))

### Other

- *(release)* start pitchfork about 0.6 ms faster on Linux by linking non-PIE ([#932](https://github.com/jdx/pitchfork/pull/932))
- *(logs)* stop the unused CP932 fixture warning on non-Windows builds ([#924](https://github.com/jdx/pitchfork/pull/924))
- *(deps)* update rust crate demand to v2.3.0 ([#919](https://github.com/jdx/pitchfork/pull/919))
- *(deps)* update rust crate demand to v2.2.0 ([#915](https://github.com/jdx/pitchfork/pull/915))
- *(deps)* update rust crate usage_rs to v6.11.1 ([#912](https://github.com/jdx/pitchfork/pull/912))
- *(deps)* lock file maintenance ([#899](https://github.com/jdx/pitchfork/pull/899))

## [2.27.0](https://github.com/jdx/pitchfork/compare/v2.26.0...v2.27.0) - 2026-09-19

### Added

- *(proxy)* stop idle proxy-started daemons ([#892](https://github.com/jdx/pitchfork/pull/892))
- *(proxy)* add setup and diagnostics for local HTTPS URLs ([#882](https://github.com/jdx/pitchfork/pull/882))
- *(proxy)* add TLS passthrough for daemon certificates and mTLS ([#881](https://github.com/jdx/pitchfork/pull/881))
- *(web)* manage project and worktree daemon stacks ([#879](https://github.com/jdx/pitchfork/pull/879))

### Fixed

- *(deps)* preserve project environment defaults for shared dependencies ([#888](https://github.com/jdx/pitchfork/pull/888))
- *(supervisor)* set HOME, USER, and LOGNAME when switching users ([#895](https://github.com/jdx/pitchfork/pull/895))
- *(boot)* preserve the invoking user's configuration in system services ([#894](https://github.com/jdx/pitchfork/pull/894))
- *(proxy)* start dependencies before serving auto-started apps ([#891](https://github.com/jdx/pitchfork/pull/891))
- *(supervisor)* never start a second supervisor beside one that lost its state record ([#887](https://github.com/jdx/pitchfork/pull/887))
- *(supervisor)* stop leaking the caller's file descriptors into the background supervisor ([#886](https://github.com/jdx/pitchfork/pull/886))

### Other

- make process and path checks portable to macOS ([#889](https://github.com/jdx/pitchfork/pull/889))
- *(deps)* update rust crate xx to v2.6.2 ([#884](https://github.com/jdx/pitchfork/pull/884))

## [2.26.0](https://github.com/jdx/pitchfork/compare/v2.25.0...v2.26.0) - 2026-09-19

### Added

- *(proxy)* add automatic hostnames for projects and worktrees ([#880](https://github.com/jdx/pitchfork/pull/880))
- *(config)* add oneshot daemons that are ready when they exit 0 ([#876](https://github.com/jdx/pitchfork/pull/876))

### Fixed

- *(supervisor)* stop trusting a stale supervisor pid after reboot or pid reuse ([#878](https://github.com/jdx/pitchfork/pull/878))
- *(proxy)* match slugs and worktree names case-insensitively ([#858](https://github.com/jdx/pitchfork/pull/858))
- *(deps)* update rust crate dirs to v7 ([#867](https://github.com/jdx/pitchfork/pull/867))
- make clippy pass on windows and check it in ci ([#854](https://github.com/jdx/pitchfork/pull/854))
- *(config)* add general.windows_shell defaulting to cmd /C ([#852](https://github.com/jdx/pitchfork/pull/852))

### Other

- *(deps)* lock file maintenance ([#861](https://github.com/jdx/pitchfork/pull/861))

## [2.25.0](https://github.com/jdx/pitchfork/compare/v2.24.2...v2.25.0) - 2026-09-11

### Added

- *(config)* attach external config files to projects ([#853](https://github.com/jdx/pitchfork/pull/853))
- *(wait)* support multiple daemons, --group, picker, and --kill on signal ([#820](https://github.com/jdx/pitchfork/pull/820))

### Fixed

- *(supervisor)* create child processes without a console window on Windows ([#849](https://github.com/jdx/pitchfork/pull/849))
- *(proxy)* rejoin cookie header fields split by an HTTP/2 client ([#845](https://github.com/jdx/pitchfork/pull/845))

### Other

- *(deps)* lock file maintenance ([#836](https://github.com/jdx/pitchfork/pull/836))
- overhaul guides and redesign the documentation site ([#834](https://github.com/jdx/pitchfork/pull/834))

## [2.24.2](https://github.com/jdx/pitchfork/compare/v2.24.1...v2.24.2) - 2026-09-05

### Other

- publish a patch release with the current packaged contents

## [2.24.1](https://github.com/jdx/pitchfork/compare/v2.24.0...v2.24.1) - 2026-09-02

### Other

- *(deps)* update rust crate usage_rs to v6.4.1 ([#804](https://github.com/jdx/pitchfork/pull/804))

## [2.24.0](https://github.com/jdx/pitchfork/compare/v2.23.0...v2.24.0) - 2026-08-31

### Added

- *(settings)* add global ready_delay default override ([#785](https://github.com/jdx/pitchfork/pull/785))

## [2.23.0](https://github.com/jdx/pitchfork/compare/v2.22.0...v2.23.0) - 2026-08-26

### Added

- improve worktree lifecycle isolation ([#746](https://github.com/jdx/pitchfork/pull/746))

### Fixed

- allow repeatable usage file attributes ([#774](https://github.com/jdx/pitchfork/pull/774))
- *(logs)* preserve insertion order in log batches ([#761](https://github.com/jdx/pitchfork/pull/761))
- *(config)* gate worktree auto-discovery behind global setting ([#755](https://github.com/jdx/pitchfork/pull/755))
- *(deps)* update rust crate mdns-sd to 0.21 ([#751](https://github.com/jdx/pitchfork/pull/751))
- *(config)* pass project mise setting to supervisor ([#750](https://github.com/jdx/pitchfork/pull/750))

### Other

- *(sponsors)* replace 37signals with omacom foundation ([#773](https://github.com/jdx/pitchfork/pull/773))
- *(deps)* update rust crate demand to v2.1.0 ([#772](https://github.com/jdx/pitchfork/pull/772))
- *(deps)* bump usage to 6.4.0 ([#766](https://github.com/jdx/pitchfork/pull/766))
- *(deps)* lock file maintenance ([#764](https://github.com/jdx/pitchfork/pull/764))
- *(settings)* resolve settings with usage-config ([#756](https://github.com/jdx/pitchfork/pull/756))
- *(cli)* replace clap with usage-rs ([#754](https://github.com/jdx/pitchfork/pull/754))
- *(deps)* update rust crate tera to v2.1.1 ([#748](https://github.com/jdx/pitchfork/pull/748))

## [2.22.0](https://github.com/jdx/pitchfork/compare/v2.21.0...v2.22.0) - 2026-08-18

### Added

- *(config)* auto-discover daemons in git worktrees and jj workspaces ([#737](https://github.com/jdx/pitchfork/pull/737))
- *(tui)* add namespace scoping to tui and list ([#736](https://github.com/jdx/pitchfork/pull/736))

### Fixed

- *(proxy)* release config lock before hosts sync to avoid self-deadlock ([#739](https://github.com/jdx/pitchfork/pull/739))
- *(cli)* render command examples as code blocks in generated docs ([#738](https://github.com/jdx/pitchfork/pull/738))
- *(deps)* update rust crate comfy-table to v8 ([#734](https://github.com/jdx/pitchfork/pull/734))

### Other

- *(deps)* update rust crate rcgen to v0.14.9 ([#743](https://github.com/jdx/pitchfork/pull/743))
- *(supervisor)* throttle full process-table refreshes with TTL cache ([#728](https://github.com/jdx/pitchfork/pull/728))

## [2.21.0](https://github.com/jdx/pitchfork/compare/v2.20.0...v2.21.0) - 2026-08-10

### Added

- *(config)* add mtime-based cache for config parsing ([#711](https://github.com/jdx/pitchfork/pull/711))
- *(start)* interactive daemon selection via demand multi-select ([#709](https://github.com/jdx/pitchfork/pull/709))

### Fixed

- *(deps)* update rust crate rmcp to v3 ([#725](https://github.com/jdx/pitchfork/pull/725))
- *(deps)* update rust crate clap_usage to v5 ([#724](https://github.com/jdx/pitchfork/pull/724))

### Other

- *(deps)* lock file maintenance ([#727](https://github.com/jdx/pitchfork/pull/727))
- *(deps)* simplify cargo version requirements ([#726](https://github.com/jdx/pitchfork/pull/726))
- *(deps)* update rust crate tera to v2.1.0 ([#722](https://github.com/jdx/pitchfork/pull/722))
- *(deps)* update rust crate schemars to v1.2.2 ([#716](https://github.com/jdx/pitchfork/pull/716))
- *(deps)* update rust crate tokio-stream to v0.1.19 ([#717](https://github.com/jdx/pitchfork/pull/717))
- *(deps)* update rust crate mdns-sd to v0.20.3 ([#715](https://github.com/jdx/pitchfork/pull/715))

## [2.20.0](https://github.com/jdx/pitchfork/compare/v2.19.0...v2.20.0) - 2026-08-02

### Added

- *(supervisor)* expand ~ in daemon dir using effective user's home ([#708](https://github.com/jdx/pitchfork/pull/708))
- *(boot)* auto-heal stale boot registration on supervisor startup ([#707](https://github.com/jdx/pitchfork/pull/707))
- *(web)* structured log display with filters in webui ([#630](https://github.com/jdx/pitchfork/pull/630))
- *(supervisor)* allow disabling client auto-start ([#678](https://github.com/jdx/pitchfork/pull/678))
- *(supervisor)* add --json flag to supervisor status ([#601](https://github.com/jdx/pitchfork/pull/601))
- *(config)* expand home-relative paths ([#675](https://github.com/jdx/pitchfork/pull/675))
- *(logs)* let the sink serve on_output hooks ([#668](https://github.com/jdx/pitchfork/pull/668))
- *(usage)* declare what each command does to the world ([#666](https://github.com/jdx/pitchfork/pull/666))
- *(logs)* let the sink decide ready_output ([#667](https://github.com/jdx/pitchfork/pull/667))

### Fixed

- deterministic IPC response attribution and whole-group stop wait ([#606](https://github.com/jdx/pitchfork/pull/606))
- *(config)* include registries in schema ([#671](https://github.com/jdx/pitchfork/pull/671))

### Other

- *(deps)* update rust crate libc to v0.2.189 ([#703](https://github.com/jdx/pitchfork/pull/703))
- *(deps)* update rust crate clap to v4.6.4 ([#702](https://github.com/jdx/pitchfork/pull/702))
- *(deps)* update rust crate glob to v0.3.4 ([#701](https://github.com/jdx/pitchfork/pull/701))
- *(deps)* update rust crate tokio-util to v0.7.19 ([#699](https://github.com/jdx/pitchfork/pull/699))
- *(deps)* update rust crate libc to v0.2.188 ([#698](https://github.com/jdx/pitchfork/pull/698))
- *(deps)* update rust crate syn to v3 ([#697](https://github.com/jdx/pitchfork/pull/697))
- *(deps)* update rust crate hyper to v1.11.0 ([#695](https://github.com/jdx/pitchfork/pull/695))
- *(deps)* update rust crate tokio to v1.53.1 ([#692](https://github.com/jdx/pitchfork/pull/692))
- *(deps)* update rust crate thiserror to v2.0.19 ([#691](https://github.com/jdx/pitchfork/pull/691))
- *(deps)* update rust crate serde to v1.0.229 ([#689](https://github.com/jdx/pitchfork/pull/689))
- *(deps)* update rust crate quote to v1.0.47 ([#687](https://github.com/jdx/pitchfork/pull/687))
- *(deps)* update rust crate serde_json to v1.0.151 ([#690](https://github.com/jdx/pitchfork/pull/690))
- *(deps)* update rust crate libc to v0.2.187 ([#685](https://github.com/jdx/pitchfork/pull/685))
- *(deps)* update rust crate proc-macro2 to v1.0.107 ([#686](https://github.com/jdx/pitchfork/pull/686))
- *(deps)* update rust crate clx to v3.0.2 ([#684](https://github.com/jdx/pitchfork/pull/684))
- *(deps)* update rust crate clap to v4.6.3 ([#683](https://github.com/jdx/pitchfork/pull/683))
- *(deps)* use rust-aware cargo resolver ([#677](https://github.com/jdx/pitchfork/pull/677))
- *(deps)* update clx ([#672](https://github.com/jdx/pitchfork/pull/672))

## [2.19.0](https://github.com/jdx/pitchfork/compare/v2.18.0...v2.19.0) - 2026-07-25

### Added

- *(logs)* capture daemon output in a sibling process ([#661](https://github.com/jdx/pitchfork/pull/661))

## [2.18.0](https://github.com/jdx/pitchfork/compare/v2.17.0...v2.18.0) - 2026-07-25

### Added

- *(supervisor)* re-adopt orphaned daemons by default after a crash ([#633](https://github.com/jdx/pitchfork/pull/633))
- *(project)* add project enter/leave/list for IDE session management ([#619](https://github.com/jdx/pitchfork/pull/619))
- *(config)* add top-level env with tera template injection ([#618](https://github.com/jdx/pitchfork/pull/618))
- *(daemons)* add --global flag to daemons add ([#621](https://github.com/jdx/pitchfork/pull/621))
- full Windows support with CI ([#602](https://github.com/jdx/pitchfork/pull/602))

### Fixed

- *(logs)* tolerate concurrent opens of the log store ([#660](https://github.com/jdx/pitchfork/pull/660))
- *(supervisor)* make child-monitor exit finalization atomic ([#659](https://github.com/jdx/pitchfork/pull/659))
- *(supervisor)* make unobserved daemon deaths retryable after a crash ([#657](https://github.com/jdx/pitchfork/pull/657))
- *(deps)* update rust crate clx to v3 ([#656](https://github.com/jdx/pitchfork/pull/656))
- *(supervisor)* verify process identity before killing orphaned daemons ([#632](https://github.com/jdx/pitchfork/pull/632))
- *(web)* resolve spa assets from app root on nested routes ([#603](https://github.com/jdx/pitchfork/pull/603))
- *(tui)* hoist shared namespace into the daemons panel title ([#622](https://github.com/jdx/pitchfork/pull/622))

### Other

- *(procs)* use div_ceil for the process-exit poll count ([#658](https://github.com/jdx/pitchfork/pull/658))
- *(deps)* update rust crate tokio to v1.53.0 ([#653](https://github.com/jdx/pitchfork/pull/653))
- *(deps)* update rust crate uuid to v1.24.0 ([#651](https://github.com/jdx/pitchfork/pull/651))
- *(deps)* update rust crate http-body-util to v0.1.4 ([#643](https://github.com/jdx/pitchfork/pull/643))
- *(deps)* update rust crate rustls to v0.23.42 ([#646](https://github.com/jdx/pitchfork/pull/646))
- *(deps)* update rust crate syn to v2.0.119 ([#647](https://github.com/jdx/pitchfork/pull/647))
- *(deps)* update rust crate tokio to v1.52.4 ([#648](https://github.com/jdx/pitchfork/pull/648))
- *(deps)* update rust crate mdns-sd to v0.20.2 ([#644](https://github.com/jdx/pitchfork/pull/644))
- *(deps)* update rust crate regex to v1.13.1 ([#645](https://github.com/jdx/pitchfork/pull/645))
- *(deps)* update rust crate globset to v0.4.19 ([#642](https://github.com/jdx/pitchfork/pull/642))
- *(deps)* update rust crate clx to v2.1.1 ([#641](https://github.com/jdx/pitchfork/pull/641))
- *(deps)* update rust crate clap to v4.6.2 ([#640](https://github.com/jdx/pitchfork/pull/640))
- *(deps)* update rust crate xx to v2.6.1 ([#611](https://github.com/jdx/pitchfork/pull/611))
- *(deps)* update rust crate ratatui to v0.30.2 ([#609](https://github.com/jdx/pitchfork/pull/609))
- *(deps)* update rust crate rcgen to v0.14.8 ([#610](https://github.com/jdx/pitchfork/pull/610))
- raise MSRV to Rust 1.88 ([#624](https://github.com/jdx/pitchfork/pull/624))

## [2.17.0](https://github.com/jdx/pitchfork/compare/v2.16.0...v2.17.0) - 2026-07-17

### Added

- *(ready-check)* add optional overall timeout for all readiness check types ([#597](https://github.com/jdx/pitchfork/pull/597))
- *(config)* support tera templates in ready check fields ([#600](https://github.com/jdx/pitchfork/pull/600))
- *(logs)* structured log improvements ([#595](https://github.com/jdx/pitchfork/pull/595))
- *(logs)* structured log highlighting ([#592](https://github.com/jdx/pitchfork/pull/592))
- *(start)* allow omitting subcommand for implicit start ([#593](https://github.com/jdx/pitchfork/pull/593))
- support structured logs ([#584](https://github.com/jdx/pitchfork/pull/584))

### Fixed

- *(schema)* do not require daemons field ([#605](https://github.com/jdx/pitchfork/pull/605))
- *(deps)* update rust crate rmcp to v2 ([#590](https://github.com/jdx/pitchfork/pull/590))

### Other

- *(deps)* lock file maintenance ([#598](https://github.com/jdx/pitchfork/pull/598))
- *(test)* migrate Rust e2e tests to bats with parallel execution ([#585](https://github.com/jdx/pitchfork/pull/585))
- *(deps)* update rust crate rcgen to v0.14.8 ([#588](https://github.com/jdx/pitchfork/pull/588))

## [2.16.0](https://github.com/jdx/pitchfork/compare/v2.15.0...v2.16.0) - 2026-07-07

### Added

- *(logs)* add message filtering with --grep, --regex ([#532](https://github.com/jdx/pitchfork/pull/532))

### Fixed

- *(config)* preserve settings on config write ([#575](https://github.com/jdx/pitchfork/pull/575))
- *(deps)* update rust crate tera to v2 ([#571](https://github.com/jdx/pitchfork/pull/571))

### Other

- *(config)* upgrade humanbyte to 0.4, consolidate byte formatting ([#582](https://github.com/jdx/pitchfork/pull/582))
- *(deps)* update rust crate ratatui to v0.30.2 ([#567](https://github.com/jdx/pitchfork/pull/567))
- *(procs)* avoid full process refresh on PROCS init and is_running ([#576](https://github.com/jdx/pitchfork/pull/576))
- *(deps)* update rust crate xx to v2.6.1 ([#570](https://github.com/jdx/pitchfork/pull/570))
- *(deps)* lock file maintenance ([#578](https://github.com/jdx/pitchfork/pull/578))
- Update sponsor references for jdx.dev ([#566](https://github.com/jdx/pitchfork/pull/566))

## [2.15.0](https://github.com/jdx/pitchfork/compare/v2.14.0...v2.15.0) - 2026-07-01

### Added

- *(logs)* add archive hook before retention pruning ([#534](https://github.com/jdx/pitchfork/pull/534))

### Fixed

- *(logs)* anchor startup log stream to max id instead of timestamp ([#560](https://github.com/jdx/pitchfork/pull/560))
- *(deps)* update rust crate tower-http to 0.7 ([#558](https://github.com/jdx/pitchfork/pull/558))
- *(deps)* update rust crate cron to 0.17 ([#556](https://github.com/jdx/pitchfork/pull/556))
- *(deps)* update rust crate itertools to 0.15 ([#557](https://github.com/jdx/pitchfork/pull/557))
- *(cron)* fire config-only cron daemons without boot_start ([#548](https://github.com/jdx/pitchfork/pull/548))
- *(supervisor)* drain output channel on daemon exit to prevent trailing log loss ([#540](https://github.com/jdx/pitchfork/pull/540))

### Other

- *(deps)* update rust crate rcgen to v0.14.8 ([#552](https://github.com/jdx/pitchfork/pull/552))
- *(deps)* lock file maintenance ([#561](https://github.com/jdx/pitchfork/pull/561))
- *(deps)* update rust crate xx to v2.6.1 ([#554](https://github.com/jdx/pitchfork/pull/554))
- *(deps)* update rust crate ratatui to v0.30.2 ([#551](https://github.com/jdx/pitchfork/pull/551))
- *(deps)* lock file maintenance lockfile maintenance ([#538](https://github.com/jdx/pitchfork/pull/538))

## [2.14.0](https://github.com/jdx/pitchfork/compare/v2.13.1...v2.14.0) - 2026-06-21

### Added

- *(cli)* add `list --status` and optimize shell completion ([#529](https://github.com/jdx/pitchfork/pull/529))
- *(logs)* add --no-timestamp flag and logs.timestamp setting ([#526](https://github.com/jdx/pitchfork/pull/526))
- *(cli)* add --json flag to display commands ([#527](https://github.com/jdx/pitchfork/pull/527))
- *(supervisor)* support configurable shell for daemon run commands ([#531](https://github.com/jdx/pitchfork/pull/531))

### Fixed

- *(deps)* update rust crate listeners to 0.6 ([#525](https://github.com/jdx/pitchfork/pull/525))
- *(tui)* scroll daemon list to keep selection visible ([#519](https://github.com/jdx/pitchfork/pull/519))
- *(proxy)* downgrade forwarded requests to HTTP/1.1 ([#515](https://github.com/jdx/pitchfork/pull/515))
- *(deps)* update dependency vue-router to v5 ([#506](https://github.com/jdx/pitchfork/pull/506))
- *(deps)* update rust crate sysinfo to 0.39 ([#500](https://github.com/jdx/pitchfork/pull/500))
- *(deps)* update rust crate rusqlite to 0.40 ([#498](https://github.com/jdx/pitchfork/pull/498))
- *(deps)* update rust crate mdns-sd to 0.20 ([#497](https://github.com/jdx/pitchfork/pull/497))

### Other

- *(deps)* update rust crate xx to v2.6.0 ([#530](https://github.com/jdx/pitchfork/pull/530))
- *(deps)* update rust crate uuid to v1.23.3 ([#523](https://github.com/jdx/pitchfork/pull/523))
- *(deps)* update rust crate regex to v1.12.4 ([#522](https://github.com/jdx/pitchfork/pull/522))
- link to all sponsors ([#513](https://github.com/jdx/pitchfork/pull/513))
- *(ui)* stop committing compiled assets ([#511](https://github.com/jdx/pitchfork/pull/511))
- *(deps)* update dependency typescript to v6 ([#503](https://github.com/jdx/pitchfork/pull/503))
- *(deps)* update rust crate xx to v2.5.4 ([#494](https://github.com/jdx/pitchfork/pull/494))

## [2.13.1](https://github.com/jdx/pitchfork/compare/v2.13.0...v2.13.1) - 2026-06-08

### Other

- move pitchfork back to jdx ([#474](https://github.com/jdx/pitchfork/pull/474))

## [2.13.0](https://github.com/jdx/pitchfork/compare/v2.12.1...v2.13.0) - 2026-06-07

### Added

- *(cli)* rename `pf config` to `pf daemons` and add `pf settings` subcommand ([#471](https://github.com/jdx/pitchfork/pull/471))
- *(logs)* add log rotate ([#470](https://github.com/jdx/pitchfork/pull/470))
- *(list)* always display fully-qualified daemon names ([#467](https://github.com/jdx/pitchfork/pull/467))
- *(cron)* add `immediate` config to control the behaviour on start ([#461](https://github.com/jdx/pitchfork/pull/461))
- add sponsors command ([#458](https://github.com/jdx/pitchfork/pull/458))

### Other

- *(web-ui)* refactor with Vue SPA + separate API endpoints ([#457](https://github.com/jdx/pitchfork/pull/457))

## [2.12.1](https://github.com/jdx/pitchfork/compare/v2.12.0...v2.12.1) - 2026-05-28

### Fixed

- *(procs)* show process-tree daemon metrics ([#435](https://github.com/jdx/pitchfork/pull/435))
- get running command directly in cron/watch instead of getting from DaemonId ([#453](https://github.com/jdx/pitchfork/pull/453))

## [2.12.0](https://github.com/jdx/pitchfork/compare/v2.11.0...v2.12.0) - 2026-05-27

### Added

- *(proxy)* support worktree ([#448](https://github.com/jdx/pitchfork/pull/448))
- *(cli)* stream output on CLI command start ([#444](https://github.com/jdx/pitchfork/pull/444))

### Fixed

- *(web)* close web log SSE streams on navigation ([#447](https://github.com/jdx/pitchfork/pull/447))

### Other

- avoid state file frequently write to disk ([#446](https://github.com/jdx/pitchfork/pull/446))

## [2.11.0](https://github.com/jdx/pitchfork/compare/v2.10.0...v2.11.0) - 2026-05-17

### Added

- *(config)* support ready_http status codes ([#437](https://github.com/jdx/pitchfork/pull/437))
- *(config)* impl daemon group ([#442](https://github.com/jdx/pitchfork/pull/442))
- *(proxy)* auto trust if possible ([#431](https://github.com/jdx/pitchfork/pull/431))
- *(proxy)* support LAN mode with mDNS ([#430](https://github.com/jdx/pitchfork/pull/430))
- *(proxy)* support wildcard subdomain ([#426](https://github.com/jdx/pitchfork/pull/426))

### Other

- avoid refresh full pid tree when Procs::new() ([#441](https://github.com/jdx/pitchfork/pull/441))
- *(build)* suit for non-Windows/MacOS/Linux build ([#429](https://github.com/jdx/pitchfork/pull/429))

## [2.10.0](https://github.com/jdx/pitchfork/compare/v2.9.1...v2.10.0) - 2026-05-05

### Added

- refine startup / tailing logs display ([#420](https://github.com/jdx/pitchfork/pull/420))
- *(proxy)* sync slug hosts ([#418](https://github.com/jdx/pitchfork/pull/418))
- inject daemon running info to tera template ([#419](https://github.com/jdx/pitchfork/pull/419))

### Fixed

- *(boot-start)* use LaunchDaemon on MacOS ([#423](https://github.com/jdx/pitchfork/pull/423))

### Other

- *(build)* use serious profile to eliminate binary size ([#424](https://github.com/jdx/pitchfork/pull/424))
- set dev profile debug to 1 ([#415](https://github.com/jdx/pitchfork/pull/415))

## [2.9.1](https://github.com/jdx/pitchfork/compare/v2.9.0...v2.9.1) - 2026-05-03

### Fixed

- *(build)* restore Windows compile and add windows CI job ([#410](https://github.com/jdx/pitchfork/pull/410))

## [2.9.0](https://github.com/jdx/pitchfork/compare/v2.8.0...v2.9.0) - 2026-05-03

### Added

- keep ANSI by default and impl PTY mode ([#408](https://github.com/jdx/pitchfork/pull/408))
- customize stop signal and refactor config types ([#406](https://github.com/jdx/pitchfork/pull/406))
- add hook `on_output` ([#399](https://github.com/jdx/pitchfork/pull/399))

## [2.8.0](https://github.com/jdx/pitchfork/compare/v2.7.0...v2.8.0) - 2026-04-28

### Added

- *(boot-start)* support system level register ([#397](https://github.com/jdx/pitchfork/pull/397))

### Fixed

- *(tui)* remove blocking loading ([#394](https://github.com/jdx/pitchfork/pull/394))

## [2.7.0](https://github.com/jdx/pitchfork/compare/v2.6.0...v2.7.0) - 2026-04-26

### Added

- *(supervisor)* run daemons as a configured user ([#384](https://github.com/jdx/pitchfork/pull/384))
- *(watch)* impl poll mode ([#353](https://github.com/jdx/pitchfork/pull/353))
- *(cli)* stop / restart --all-global / --all-local ([#385](https://github.com/jdx/pitchfork/pull/385))
- version check in IPC ([#354](https://github.com/jdx/pitchfork/pull/354))

### Fixed

- pass error when failed to parse toml ([#386](https://github.com/jdx/pitchfork/pull/386))

### Other

- *(deps)* update rust crate xx to v2.5.4 ([#378](https://github.com/jdx/pitchfork/pull/378))
- *(deps)* lock file maintenance ([#371](https://github.com/jdx/pitchfork/pull/371))
- *(deps)* update rust crate xx to v2.5.4 ([#363](https://github.com/jdx/pitchfork/pull/363))
- *(deps)* update rust crate hyper-rustls to v0.27.9 ([#359](https://github.com/jdx/pitchfork/pull/359))
- *(deps)* update rust crate rmcp to v1.5.0 ([#364](https://github.com/jdx/pitchfork/pull/364))
- *(deps)* update rust crate libc to v0.2.185 ([#360](https://github.com/jdx/pitchfork/pull/360))
- *(deps)* update rust crate tokio to v1.52.1 ([#365](https://github.com/jdx/pitchfork/pull/365))
- *(deps)* update rust crate uuid to v1.23.1 ([#362](https://github.com/jdx/pitchfork/pull/362))
- *(deps)* update rust crate rustls to v0.23.38 ([#361](https://github.com/jdx/pitchfork/pull/361))
- *(deps)* update rust crate clap to v4.6.1 ([#358](https://github.com/jdx/pitchfork/pull/358))
- *(deps)* update rust crate axum to v0.8.9 ([#357](https://github.com/jdx/pitchfork/pull/357))

## [2.6.0](https://github.com/jdx/pitchfork/compare/v2.5.0...v2.6.0) - 2026-04-12

### Added

- *(proxy)* auto start when visiting the proxied URL ([#347](https://github.com/jdx/pitchfork/pull/347))

### Fixed

- some issues related to sudo supervisor ([#323](https://github.com/jdx/pitchfork/pull/323))
- *(port)* should fail when ready_port is in use ([#350](https://github.com/jdx/pitchfork/pull/350))
- *(deps)* update rcgen to 0.14 ([#349](https://github.com/jdx/pitchfork/pull/349))
- *(deps)* update reqwest to 0.13 ([#348](https://github.com/jdx/pitchfork/pull/348))
- detect port conflicts on loopback addresses, not just 0.0.0.0 ([#345](https://github.com/jdx/pitchfork/pull/345))
- narrow REAPED_STATUSES cfg to non-Linux unix only ([#346](https://github.com/jdx/pitchfork/pull/346))
- *(deps)* update rust crate ratatui to 0.30 ([#331](https://github.com/jdx/pitchfork/pull/331))
- *(deps)* update rust crate toml to v1 ([#344](https://github.com/jdx/pitchfork/pull/344))
- *(deps)* update rust crate strum to 0.28 ([#334](https://github.com/jdx/pitchfork/pull/334))
- *(deps)* update rust crate notify-debouncer-full to 0.7 ([#330](https://github.com/jdx/pitchfork/pull/330))
- *(deps)* update rust crate nix to 0.31 ([#329](https://github.com/jdx/pitchfork/pull/329))
- *(deps)* update rust crate listeners to 0.5 ([#328](https://github.com/jdx/pitchfork/pull/328))
- *(deps)* update rust crate sysinfo to 0.38 ([#335](https://github.com/jdx/pitchfork/pull/335))
- *(deps)* update rust crate cron to 0.16 ([#324](https://github.com/jdx/pitchfork/pull/324))
- *(deps)* update rust crate crossterm to 0.29 ([#325](https://github.com/jdx/pitchfork/pull/325))

### Other

- *(deps)* update rust crate rmcp to v1.4.0 ([#327](https://github.com/jdx/pitchfork/pull/327))

## [2.5.0](https://github.com/jdx/pitchfork/compare/v2.4.0...v2.5.0) - 2026-04-10

### Added

- *(port-management)* impl proxy for local dev ([#293](https://github.com/jdx/pitchfork/pull/293))

### Other

- *(deps)* update rust crate indexmap to v2.14.0 ([#321](https://github.com/jdx/pitchfork/pull/321))
- *(deps)* update rust crate xx to v2.5.3 ([#322](https://github.com/jdx/pitchfork/pull/322))
- *(deps)* update rust crate tokio to v1.51.1 ([#320](https://github.com/jdx/pitchfork/pull/320))
- update inconsistencies in docs ([#312](https://github.com/jdx/pitchfork/pull/312))

## [2.4.0](https://github.com/jdx/pitchfork/compare/v2.3.0...v2.4.0) - 2026-04-09

### Added

- add mcp tools ([#311](https://github.com/jdx/pitchfork/pull/311))
- impl container mode ([#305](https://github.com/jdx/pitchfork/pull/305))

### Fixed

- use correct base dir for `.config/pitchfork.toml` case ([#307](https://github.com/jdx/pitchfork/pull/307))
- use FSEvent on macos to avoid `Too many files` ([#301](https://github.com/jdx/pitchfork/pull/301))

### Other

- *(deps)* lock file maintenance ([#310](https://github.com/jdx/pitchfork/pull/310))

## [2.3.0](https://github.com/jdx/pitchfork/compare/v2.2.0...v2.3.0) - 2026-03-31

### Added

- impl memory/cpu limit ([#294](https://github.com/jdx/pitchfork/pull/294))

## [2.2.0](https://github.com/jdx/pitchfork/compare/v2.1.0...v2.2.0) - 2026-03-24

### Added

- *(hooks)* add `on_stop` and `on_exit` ([#291](https://github.com/jdx/pitchfork/pull/291))
- impl `start --all-local` and `--all-global` ([#282](https://github.com/jdx/pitchfork/pull/282))

### Other

- *(deps)* lock file maintenance ([#292](https://github.com/jdx/pitchfork/pull/292))

## [2.1.0](https://github.com/jdx/pitchfork/compare/v2.0.0...v2.1.0) - 2026-03-08

### Added

- add `settings.toml` ([#275](https://github.com/jdx/pitchfork/pull/275))

### Fixed

- correct json schema for DaemonId ([#277](https://github.com/jdx/pitchfork/pull/277))
- *(supervisor)* prevent file descriptor leaks in SSE streaming and IPC ([#267](https://github.com/jdx/pitchfork/pull/267))
- fixed scroll disabled when log <20 lines ([#268](https://github.com/jdx/pitchfork/pull/268))

### Other

- Support .config/pitchfork.toml ([#265](https://github.com/jdx/pitchfork/pull/265))
- *(README)* update broken link ([#270](https://github.com/jdx/pitchfork/pull/270))

## [2.0.0](https://github.com/jdx/pitchfork/compare/v1.6.0...v2.0.0) - 2026-03-04

### Added

- *(port-management)* Add port conflict detection and auto-bump support ([#259](https://github.com/jdx/pitchfork/pull/259))

### Fixed

- fixed tui log rendering and scroll behavior ([#264](https://github.com/jdx/pitchfork/pull/264))
- *(config)* correct pitchfork config add to generate valid TOML ([#258](https://github.com/jdx/pitchfork/pull/258))
- *(watch)* implement file watching for daemon auto-restart ([#255](https://github.com/jdx/pitchfork/pull/255))
- *(logs)* bypass pager when --tail is active ([#253](https://github.com/jdx/pitchfork/pull/253))

### Other

- [**breaking**] add namespace to daemon id ([#213](https://github.com/jdx/pitchfork/pull/213))
- *(deps)* lock file maintenance ([#263](https://github.com/jdx/pitchfork/pull/263))
- Update README.md ([#254](https://github.com/jdx/pitchfork/pull/254))

## [1.6.0](https://github.com/jdx/pitchfork/compare/v1.5.0...v1.6.0) - 2026-02-21

### Added

- *(web)* add PITCHFORK_WEB_PATH support for reverse proxy path prefixes ([#244](https://github.com/jdx/pitchfork/pull/244))
- add daemon lifecycle hooks and retry count env vars ([#245](https://github.com/jdx/pitchfork/pull/245))

### Fixed

- pass cwd to ready_cmd spawning ([#243](https://github.com/jdx/pitchfork/pull/243))

## [1.5.0](https://github.com/jdx/pitchfork/compare/v1.4.3...v1.5.0) - 2026-02-16

### Added

- *(supervisor)* use process groups for atomic daemon shutdown ([#239](https://github.com/jdx/pitchfork/pull/239))
- SIGKILL after SIGTERM ([#238](https://github.com/jdx/pitchfork/pull/238))

## [1.4.2](https://github.com/jdx/pitchfork/compare/v1.4.1...v1.4.2) - 2026-02-11

### Fixed

- *(state)* fix Errored(None) producing invalid TOML state file ([#231](https://github.com/jdx/pitchfork/pull/231))

## [1.4.0](https://github.com/jdx/pitchfork/compare/v1.3.0...v1.4.0) - 2026-02-11

### Added

- *(config)* add `dir` and `env` fields for daemons ([#227](https://github.com/jdx/pitchfork/pull/227))

### Fixed

- *(status)* return error when daemon not found and improve test diagnostics ([#224](https://github.com/jdx/pitchfork/pull/224))

## [1.3.0](https://github.com/jdx/pitchfork/compare/v1.2.0...v1.3.0) - 2026-02-01

### Added

- *(list)* show available daemons and align logics with TUI ([#206](https://github.com/jdx/pitchfork/pull/206))
- *(logs)* support `--since <humantime>`, use pager by default ([#204](https://github.com/jdx/pitchfork/pull/204))
- support `pitchfork.local.toml` ([#198](https://github.com/jdx/pitchfork/pull/198))
- impl `stop --all` ([#195](https://github.com/jdx/pitchfork/pull/195))
- beautify web ui ([#191](https://github.com/jdx/pitchfork/pull/191))
- add ready_cmd option ([#187](https://github.com/jdx/pitchfork/pull/187))

### Fixed

- refactor the logic of stopping a daemon and add tests ([#192](https://github.com/jdx/pitchfork/pull/192))

### Other

- re-order code to suit for multi-frontend structure ([#197](https://github.com/jdx/pitchfork/pull/197))
- *(deps)* update rust crate xx to v2.3.1 ([#203](https://github.com/jdx/pitchfork/pull/203))
- *(deps)* update rust crate clap to v4.5.56 ([#202](https://github.com/jdx/pitchfork/pull/202))
- *(ci)* run linting on all files in CI ([#196](https://github.com/jdx/pitchfork/pull/196))
- Update README.md logo ([#184](https://github.com/jdx/pitchfork/pull/184))

## [1.2.0](https://github.com/jdx/pitchfork/compare/v1.1.0...v1.2.0) - 2026-01-19

### Added

- enhance miette error diagnostics with source highlighting and URLs ([#183](https://github.com/jdx/pitchfork/pull/183))
- add structured IPC error types with miette diagnostics ([#181](https://github.com/jdx/pitchfork/pull/181))
- add structured config error types with file path context ([#182](https://github.com/jdx/pitchfork/pull/182))
- add config editor to TUI for creating and editing daemons ([#171](https://github.com/jdx/pitchfork/pull/171))
- add custom diagnostic error types with miette ([#180](https://github.com/jdx/pitchfork/pull/180))

### Other

- improve miette error handling adoption ([#177](https://github.com/jdx/pitchfork/pull/177))
- modularize supervisor.rs into focused submodules ([#175](https://github.com/jdx/pitchfork/pull/175))

## [1.1.0](https://github.com/jdx/pitchfork/compare/v1.0.2...v1.1.0) - 2026-01-19

### Added

- add file watching to auto-restart daemons ([#165](https://github.com/jdx/pitchfork/pull/165))
- support boolean values for retry configuration ([#170](https://github.com/jdx/pitchfork/pull/170))
- disable web UI by default ([#172](https://github.com/jdx/pitchfork/pull/172))
- auto-generate JSON schema from Rust types ([#167](https://github.com/jdx/pitchfork/pull/167))

### Fixed

- improve cron watcher granularity for sub-minute schedules ([#163](https://github.com/jdx/pitchfork/pull/163))
- improve log file position tracking accuracy ([#164](https://github.com/jdx/pitchfork/pull/164))

## [1.0.2](https://github.com/jdx/pitchfork/compare/v1.0.1...v1.0.2) - 2026-01-19

### Fixed

- handle channel send errors in watch_files.rs ([#157](https://github.com/jdx/pitchfork/pull/157))
- implement clean IPC server shutdown ([#154](https://github.com/jdx/pitchfork/pull/154))
- replace unwraps with proper error handling in deps.rs ([#153](https://github.com/jdx/pitchfork/pull/153))

### Other

- *(deps)* lock file maintenance ([#158](https://github.com/jdx/pitchfork/pull/158))

## [1.0.1](https://github.com/jdx/pitchfork/releases/tag/v1.0.1) - 2026-01-19

### Fixed

- correct tag ref format for release asset uploads ([#149](https://github.com/jdx/pitchfork/pull/149))

## [1.0.0](https://github.com/jdx/pitchfork/releases/tag/v1.0.0) - 2026-01-19

### Added

- implement daemon dependency resolution ([#135](https://github.com/jdx/pitchfork/pull/135))
- add restart command to CLI ([#134](https://github.com/jdx/pitchfork/pull/134))

### Fixed

- restart command preserves daemon dependency configuration ([#142](https://github.com/jdx/pitchfork/pull/142))
- add missing depends field to restart command ([#136](https://github.com/jdx/pitchfork/pull/136))
- set IPC socket permissions to 0600 for security ([#133](https://github.com/jdx/pitchfork/pull/133))
- handle shell command parsing errors instead of silently failing ([#132](https://github.com/jdx/pitchfork/pull/132))

### Other

- bump version to 1.0.0 ([#147](https://github.com/jdx/pitchfork/pull/147))
- release v0.3.1 ([#121](https://github.com/jdx/pitchfork/pull/121))
- reduce unnecessary daemon cloning in loops ([#144](https://github.com/jdx/pitchfork/pull/144))
- use periodic log flushing instead of per-line ([#139](https://github.com/jdx/pitchfork/pull/139))
- refresh only tracked PIDs instead of all processes ([#141](https://github.com/jdx/pitchfork/pull/141))
- cache compiled regex patterns ([#143](https://github.com/jdx/pitchfork/pull/143))

### Security

- add rate limiting to IPC server ([#137](https://github.com/jdx/pitchfork/pull/137))
- canonicalize config paths to prevent symlink exploitation ([#138](https://github.com/jdx/pitchfork/pull/138))
- add centralized daemon ID validation ([#140](https://github.com/jdx/pitchfork/pull/140))

## [0.3.1](https://github.com/jdx/pitchfork/compare/v0.3.0...v0.3.1) - 2026-01-19

### Added

- implement daemon dependency resolution ([#135](https://github.com/jdx/pitchfork/pull/135))
- add restart command to CLI ([#134](https://github.com/jdx/pitchfork/pull/134))

### Fixed

- restart command preserves daemon dependency configuration ([#142](https://github.com/jdx/pitchfork/pull/142))
- add missing depends field to restart command ([#136](https://github.com/jdx/pitchfork/pull/136))
- set IPC socket permissions to 0600 for security ([#133](https://github.com/jdx/pitchfork/pull/133))
- handle shell command parsing errors instead of silently failing ([#132](https://github.com/jdx/pitchfork/pull/132))

### Other

- reduce unnecessary daemon cloning in loops ([#144](https://github.com/jdx/pitchfork/pull/144))
- use periodic log flushing instead of per-line ([#139](https://github.com/jdx/pitchfork/pull/139))
- refresh only tracked PIDs instead of all processes ([#141](https://github.com/jdx/pitchfork/pull/141))
- cache compiled regex patterns ([#143](https://github.com/jdx/pitchfork/pull/143))

### Security

- add rate limiting to IPC server ([#137](https://github.com/jdx/pitchfork/pull/137))
- canonicalize config paths to prevent symlink exploitation ([#138](https://github.com/jdx/pitchfork/pull/138))
- add centralized daemon ID validation ([#140](https://github.com/jdx/pitchfork/pull/140))

## [0.3.0](https://github.com/jdx/pitchfork/compare/v0.2.1...v0.3.0) - 2026-01-18

### Added

- *(web)* add devilish pitchfork theming to web UI ([#115](https://github.com/jdx/pitchfork/pull/115))
- *(web)* add web UI for daemon management ([#112](https://github.com/jdx/pitchfork/pull/112))
- show startup logs on successful daemon start ([#111](https://github.com/jdx/pitchfork/pull/111))
- add HTTP ready check for daemon startup ([#110](https://github.com/jdx/pitchfork/pull/110))
- delay autostopping daemons when leaving directory ([#108](https://github.com/jdx/pitchfork/pull/108))
- *(logs)* clear all logs when no daemon specified ([#109](https://github.com/jdx/pitchfork/pull/109))
- *(list)* show error messages in daemon list output ([#107](https://github.com/jdx/pitchfork/pull/107))
- refactor the code structure of `start` and `run`, allowing for parallel starting daemons ([#56](https://github.com/jdx/pitchfork/pull/56))
- [**breaking**] support auto start on boot ([#53](https://github.com/jdx/pitchfork/pull/53))
- print logs when failed on `pf start|run` ([#52](https://github.com/jdx/pitchfork/pull/52))
- [**breaking**] support global system/user config ([#46](https://github.com/jdx/pitchfork/pull/46))
- *(test)* refactor tests and add tests for `interval_watch` and `cron_watch` ([#45](https://github.com/jdx/pitchfork/pull/45))

### Fixed

- add timeouts to IPC operations to prevent shell hook hangs ([#106](https://github.com/jdx/pitchfork/pull/106))
- *(deps)* update rust crate toml to 0.9 ([#50](https://github.com/jdx/pitchfork/pull/50))
- replace panics with proper error handling ([#90](https://github.com/jdx/pitchfork/pull/90))
- *(deps)* update rust crate notify to v8 ([#78](https://github.com/jdx/pitchfork/pull/78))
- *(deps)* update rust crate duct to v1 ([#72](https://github.com/jdx/pitchfork/pull/72))
- *(deps)* update rust crate dirs to v6 ([#64](https://github.com/jdx/pitchfork/pull/64))
- *(deps)* update rust crate cron to 0.15 ([#48](https://github.com/jdx/pitchfork/pull/48))
- *(deps)* update rust crate sysinfo to 0.37 ([#49](https://github.com/jdx/pitchfork/pull/49))
- *(deps)* update rust crate itertools to 0.14 ([#33](https://github.com/jdx/pitchfork/pull/33))
- *(deps)* update rust crate strum to 0.27 ([#35](https://github.com/jdx/pitchfork/pull/35))
- *(deps)* update rust crate console to 0.16 ([#32](https://github.com/jdx/pitchfork/pull/32))
- give a user-friendly error when the work fails ([#44](https://github.com/jdx/pitchfork/pull/44))

### Other

- *(cli)* add long_about with examples to CLI commands ([#91](https://github.com/jdx/pitchfork/pull/91))
- fix documentation issues and inconsistencies ([#89](https://github.com/jdx/pitchfork/pull/89))
- *(deps)* lock file maintenance ([#88](https://github.com/jdx/pitchfork/pull/88))
- *(deps)* update rust crate serde_json to v1.0.149 ([#87](https://github.com/jdx/pitchfork/pull/87))
- *(deps)* lock file maintenance ([#85](https://github.com/jdx/pitchfork/pull/85))
- *(deps)* update rust crate serde_json to v1.0.148 ([#84](https://github.com/jdx/pitchfork/pull/84))
- *(deps)* update rust crate tempfile to v3.24.0 ([#82](https://github.com/jdx/pitchfork/pull/82))
- *(deps)* update rust crate rmp-serde to v1.3.1 ([#80](https://github.com/jdx/pitchfork/pull/80))
- *(deps)* update rust crate serde_json to v1.0.147 ([#81](https://github.com/jdx/pitchfork/pull/81))
- *(deps)* lock file maintenance ([#79](https://github.com/jdx/pitchfork/pull/79))
- *(deps)* update rust crate shell-words to v1.1.1 ([#77](https://github.com/jdx/pitchfork/pull/77))
- *(deps)* lock file maintenance ([#76](https://github.com/jdx/pitchfork/pull/76))
- *(deps)* update rust crate log to v0.4.29 ([#75](https://github.com/jdx/pitchfork/pull/75))
- *(deps)* lock file maintenance ([#73](https://github.com/jdx/pitchfork/pull/73))
- *(deps)* lock file maintenance ([#68](https://github.com/jdx/pitchfork/pull/68))
- *(deps)* lock file maintenance ([#65](https://github.com/jdx/pitchfork/pull/65))
- *(deps)* lock file maintenance ([#62](https://github.com/jdx/pitchfork/pull/62))
- *(deps)* update rust crate clap to v4.5.51 ([#60](https://github.com/jdx/pitchfork/pull/60))
- *(deps)* lock file maintenance ([#59](https://github.com/jdx/pitchfork/pull/59))
- *(deps)* update rust crate clap to v4.5.50 ([#57](https://github.com/jdx/pitchfork/pull/57))
- Update README ([#55](https://github.com/jdx/pitchfork/pull/55))
- *(deps)* lock file maintenance ([#54](https://github.com/jdx/pitchfork/pull/54))
- *(deps)* lock file maintenance ([#47](https://github.com/jdx/pitchfork/pull/47))
