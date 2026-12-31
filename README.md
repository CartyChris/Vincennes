# Vincennes

An unofficial Mac app for [Venice AI](https://venice.ai). It is not made, endorsed or supported by Venice.ai.

Vincennes puts four things in one window:

- **The live Venice site.** You sign in on Venice's own page and use it as you would in a browser.
- **A studio over the site.** Write prompts and paste them into Venice, keep a prompt library, or work through a job with a guided relay. You press Send yourself.
- **An Artifact Lab.** It runs the pages, React components and scripts that Venice writes, presses their controls, checks them at three widths and lists what broke.
- **Orchestration.** Agents, crews, model comparisons and builds that test and repair themselves, through Venice's official API.

## What uses your account and what costs money

| Part | How it reaches Venice | Cost |
|---|---|---|
| Venice tab | Your own sign-in on Venice's site | Your Venice account and plan, as usual |
| Compose and Relay | You paste, press Send and copy the answer | Same as above |
| Artifact Lab tests | Not at all, they run on your Mac | Free |
| "Fix in Venice" | Writes a message for you to send in your own chat | Your Venice account and plan |
| "Fix with the API" | API key | Billed to your API balance |
| Chats, Orchestrate, Media | API key | Billed to your API balance |
| Prompt library | Not at all | Free |
| Venice characters | API key | Uses your API key |

API spending stops at $5 a day and $1 a run unless you change it in Settings. The amounts are worked out on your Mac from Venice's listed prices. Where Venice lists no price, Vincennes uses a cautious estimate. Your balance on Venice is the exact figure.

## Get it

Download [Vincennes.zip](https://raw.githubusercontent.com/CartyChris/Vincennes/download/Vincennes.zip), the newest build that passed every check, and follow [docs/INSTALL.md](docs/INSTALL.md). It needs macOS 14 or later, on Apple silicon or Intel.

The app is not signed with a paid Apple certificate, so macOS warns you the first time you open it. The install page explains what to do.

## Screenshots

These were taken in Practice mode, so the answers in them are made up.

The studio over the site, with the Lab open:

![The Venice tab with the Lab panel beside it](https://raw.githubusercontent.com/CartyChris/Vincennes/screenshots/03-site-lab.png)

A build that tests and repairs its own page:

![The Artifact Lab](https://raw.githubusercontent.com/CartyChris/Vincennes/screenshots/04-lab.png)

The same prompt given to several models:

![A model comparison](https://raw.githubusercontent.com/CartyChris/Vincennes/screenshots/08-arena.png)

## Practice mode

```
open -n Vincennes.app --args --practice
```

Practice mode lets you try the app with no account and no key. The site is a stand-in page and the answers are made up. Nothing goes online and nothing costs money.

## Build from source

You need Xcode 26 or later and Rust 1.99 or later, installed with rustup.

```
git clone https://github.com/CartyChris/Vincennes.git
cd Vincennes
scripts/bundle.sh
open dist/Vincennes.app
```

## Status

This is an early version, 0.2.0.

Covered by automated tests:

- the core, against a local stand-in for Venice's API
- the Lab, in WebKit and Chromium, including a page that tries to reach the network
- the Mac app, against a practice page and the same stand-in

Not tested:

- **The app has never been opened signed in to Venice.**
- **No live call to Venice's API has been made.**
- The field names for background removal (cutout) uploads, price quotes and model constraints are inferred from Venice's published MCP client and docs. They may need changes.

[docs/TESTING.md](docs/TESTING.md) has a short checklist for trying it with a real account.

## Limits

- **No passkeys.** An app like this can't use them on another company's site without an entitlement that Apple grants.
- **Google may refuse to sign you in** inside an app. Use email on Venice's page instead.
- **No scripts on Venice's pages.** Section 12(d) of Venice's terms bars scripted, looped or automated requests through its website. Vincennes runs no code of its own there and never sends a message for you. Automation goes through the API.
- The Lab finds faults that show when a page runs. A pass doesn't prove that a page is correct or safe.

## Layout

| Folder | What is in it |
|---|---|
| `app/` | The Mac app, in Swift |
| `core/` | API client, orchestration, storage and rules, in Rust |
| `lab/` | The scripts that test an artifact, and the libraries it may use |
| `scripts/` | Build and packaging |
| `docs/` | [Design](docs/DESIGN.md), [core protocol](docs/PROTOCOL.md), [install](docs/INSTALL.md), [testing](docs/TESTING.md) |

## Licence

No licence has been chosen yet. Until one is, the usual copyright rules apply. The licences of the bundled libraries are in [lab/vendor/LICENSES.md](lab/vendor/LICENSES.md).
