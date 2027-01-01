# Testing

No suite contacts Venice or needs a key. The core and the app talk to a local stand-in, `core/vincennes-mock`.

## Run the suites

**Core** (macOS or Linux):

```
cd core
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

**Lab scripts** (Node, no browser):

```
cd lab/tests
npm ci --ignore-scripts
npm test
```

**Lab in real browser engines:**

```
cd lab/tests
npx playwright install webkit chromium
npm run test:browser
```

**Mac app** (Xcode 26 or later):

```
scripts/core.sh
swift test --package-path app
```

**App bundle and screenshots:** `scripts/bundle.sh` builds `dist/Vincennes.app`. `scripts/tour.sh` opens it in Practice mode, walks through the main screens and saves pictures in `dist/shots`. The Terminal needs permission to record the screen.

`testKeychainRoundTrip` is skipped when a real key is saved on the Mac, so that it can't replace it.

## Safety properties

The properties are described in [DESIGN.md](DESIGN.md). Rust tests are in `core/vincennes-core/src`, Swift tests in `app/Tests/VincennesKitTests`.

| # | Property | Tests |
|---|---|---|
| S1 | No scripts or handlers of ours on Venice's site | `SiteTests.testSiteViewHasNoScriptsOrHandlers` |
| S2 | A page can't reach native code, and only capped text comes through | `LabTests.testTelemetryIsCapped`; Rust `page_text_is_capped_and_cleaned`, `no_report_can_panic` |
| S3 | An artifact is closed off from the network and from other sessions | `LabTests.testHostileArtifactReachesNothing`, `LabTests.testAnotherSessionIsOutOfReach`; Rust `closed_network_names_no_host`, `cdn_opens_code_only`, `sessions_are_separate_and_close`; browser `a hostile page reaches nobody`, `frames, workers and pings reach nobody` |
| S4 | The API key stays in the Keychain and the request header | Rust `the_key_never_leaves_the_header`, `debug_never_shows_the_key`; `StudioTests.testKeychainRoundTrip` |
| S5 | Model output is data, and risky steps ask first | Rust `an_agent_uses_every_tool`, `refused_tools_do_not_end_the_run`, `permission_for_a_run_covers_only_that_host_or_tool`, `only_public_https_pages`, `data_cannot_close_its_own_block`, `video_and_music_need_a_confirmed_price`, `files_and_commands_need_the_helper_and_a_folder`, `a_refused_change_is_not_made`, `with_files_at_hand_looking_outside_is_asked_every_time`; helper `nothing_outside_can_be_reached`, `commands_and_files_stay_in_the_folder`, `no_tool_is_told_to_skip_its_own_checks` |
| S6 | Runs stop at their limits | Rust `limits_stop_a_run`, `a_long_answer_is_stopped_while_it_streams`, `parallel_agents_share_the_run_limit`, `a_lookup_needs_money_left`, `a_model_without_a_price_is_held_to_the_limits`, `without_any_price_the_limits_still_bind` |
| S7 | The site works when the studio doesn't | `SiteTests.testSiteWorksWithoutTheCore`, `SiteTests.testFallbackAgreesWithTheCore` |
| S8 | A command stays in its folder | Helper `the_sandbox_holds` (macOS only), `without_a_sandbox_no_command_runs` |
| S9 | Only the right program on this Mac gets in | Rust `only_the_right_caller_gets_in`, `secrets_compare_whole`, `the_door_closes_and_takes_only_the_right_token` |
| S10 | A relay sends nothing and runs only what was offered | Rust `a_relay_brings_tools_to_the_site_and_sends_nothing`, `a_relay_can_offer_the_persons_own_tools`; `StudioTests.testRelayBringsToolsToTheSite` |

Tests in `lab/tests/browser.spec.mjs` whose names start with `hole:` record ways out that the page's scripts and policy don't close. The app has to close those itself. [lab/README.md](../lab/README.md) lists them.

## What CI runs

`.github/workflows/ci.yml` runs on every push to `main` and on every pull request:

| Job | Machine | What it does |
|---|---|---|
| Core (Linux) | Ubuntu 24.04 | Format, clippy and all Rust tests |
| Artifact Lab in WebKit and Chromium | macOS 26 | Lab script tests and browser tests |
| Mac app tests | macOS 26 | Tests the helper and its sandbox, builds the core and runs the Swift tests |
| Mac download | macOS 26 | Builds the app, takes the tour, and keeps the zip, its checksum and the pictures |

## Try it with a real account

None of this has been done yet. Do it on a signed-in Mac. Steps 7 to 9, 15 and 16 use your API balance, so set a low daily limit first.

1. Sign in with email on Venice's page, quit, reopen, and check that you are still signed in.
2. Open each part of Venice's site you use, and try an upload, a download and the microphone.
3. Click Venice's message box, choose "Paste into Venice", and check that the text arrives and isn't sent.
4. Ask Venice for a small web page, copy the code, and choose "Test in Lab".
5. Choose "Fix in Venice" on a failed test, then send the message yourself.
6. Work through one "Build and test" relay from start to finish.
7. Save an API key and check that the model list shows real names and prices.
8. Send one short chat, then compare its cost in Settings with Venice's own usage page.
9. Start a "Build and test" run with a $0.25 limit, and an agent that searches. Check that it asks first.
10. Start Ollama or LM Studio with a small model, press "Look again" on the Engines page, and ask it something.
11. Connect the helper as INSTALL.md says. Ask Claude Code or another tool you use one question in a chat.
12. Start "Work in a folder" on a copy of a small project, with a check such as `npm test`. Look at the change before you keep it.
13. Use the Answer relay on Venice's site with sums turned on, and see whether the model there asks for the tool.
14. Turn on "Let other programs use Vincennes", add it to Claude Code with the line shown, and ask it to list Vincennes' models.
15. Run "Test the boost" with three prompts of your own and the model you use most.
16. Make one image and remove its background, then check that a video shows a price before it starts.
