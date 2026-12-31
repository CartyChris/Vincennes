# Install Vincennes

Vincennes needs macOS 14 or later, on Apple silicon or Intel.

## Download

1. Download [Vincennes.zip](https://raw.githubusercontent.com/CartyChris/Vincennes/download/Vincennes.zip) and [its checksum](https://raw.githubusercontent.com/CartyChris/Vincennes/download/Vincennes.zip.sha256). They are the newest build that passed every check.
2. Check that the download is intact:

   ```
   cd ~/Downloads
   shasum -a 256 Vincennes.zip
   cat Vincennes.zip.sha256
   ```

   The two long codes must be the same. If they differ, delete the file and download it again. If your browser unpacked the zip by itself, look for the zip in the Trash, or turn that off in the browser and download it again.
3. Open the zip and move `Vincennes.app` to your Applications folder.

## Open it the first time

macOS will say that it can't verify the developer. That is because the app isn't signed with a paid Apple certificate, so Apple hasn't checked it.

1. Open Vincennes once and close the warning.
2. Open System Settings, then Privacy & Security.
3. Scroll down to the message about Vincennes and choose Open Anyway.
4. Confirm with your password or Touch ID.

Apple describes these steps in [Open a Mac app from an unknown developer](https://support.apple.com/guide/mac-help/mh40616/mac).

On some versions of macOS, and on Macs managed by a company or school, this may still refuse. Building the app yourself avoids the warning, because macOS checks only apps that were downloaded.

## Build it yourself

Install Xcode 26 or later and Rust 1.99 or later with rustup, then:

```
git clone https://github.com/CartyChris/Vincennes.git
cd Vincennes
scripts/bundle.sh
```

The app is `dist/Vincennes.app`. Move it to Applications.

If you have an Apple signing certificate, name it when you build:

```
SIGN_IDENTITY="Developer ID Application: Your Name (TEAMID)" scripts/bundle.sh
```

`security find-identity -v -p codesigning` lists the certificates on your Mac. The script signs the app but doesn't have Apple notarize it. Other people who download it still get the warning until you do that.

## Sign in to Venice

Sign in on Venice's own page in the Venice tab. Vincennes doesn't see your password. If Google refuses to sign you in, use your email. Passkeys don't work inside the app.

## Add an API key

Venice's models, Media and characters need a key. The Venice tab, the relay, the Lab and models on your own Mac don't.

1. Open Settings (⌘,) and choose "Get a key on Venice".
2. Create a key on Venice's page and copy it.
3. Go back to Settings, paste it and choose "Save key".

Venice bills these calls to your API balance. Settings also has the daily limit and the limit for one run.

## Use local models

Start Ollama, LM Studio or another local server, then open Engines (⌘7) and press "Look again". Its models are then in every model menu. macOS may ask whether Vincennes may use your local network: that is for servers on other computers, and you can refuse it if you have none.

## Connect your command-line tools

Claude Code, Codex and the others, folders, commands and MCP servers need the helper. It is a small program inside the app.

1. Move Vincennes to Applications and open it once from there.
2. Open Engines (⌘7), copy the line it shows, and run it in Terminal:

   ```
   /Applications/Vincennes.app/Contents/Helpers/vincennes helper install
   ```

3. Copy the code it prints, paste it in Engines and press Connect. The code works like a password, so keep it to yourself.

The helper then starts when you log in, and macOS may tell you so. To try it without that, run `vincennes helper` instead and leave the Terminal window open.

If macOS says that it can't check `vincennes`, choose Open Anyway in System Settings under Privacy & Security, as for the app. This hasn't been tried with a downloaded copy yet. A copy you build yourself doesn't have this problem.

`vincennes connect` shows the code again, `vincennes doctor` shows what was found, and `vincennes helper uninstall` stops the helper and takes away its login item.

Your own MCP servers: `vincennes tool import` lists those set up in Claude, and `vincennes tool import NAME` takes one over. `vincennes tool add NAME -- COMMAND` adds another.

## Where your data is

| What | Where |
|---|---|
| Chats, runs, artifacts, media and Venice's site data | `~/Library/Containers/io.github.cartychris.vincennes` |
| The helper's codes, and the tools and servers you added | `~/.vincennes`, readable only by you |
| The helper's login item, if you installed it | `~/Library/LaunchAgents` |
| Your API key | Your login Keychain, under `app.vincennes.venice-api` |
| Files you download from Venice | Your Downloads folder |

Venice keeps some chats only in the browser. The ones you make in Vincennes may exist only in the folder above.

## Update

Quit Vincennes and replace the app in Applications. Your data stays. If you use the helper, run `vincennes helper install` again so that the new one starts. You may have to choose Open Anyway again.

After an update, macOS may ask again whether Vincennes may use the key in your Keychain. That is because each build without a paid certificate looks like a new app. Enter your Mac password and choose Always Allow.

## Remove

1. If you installed the helper, run `/Applications/Vincennes.app/Contents/Helpers/vincennes helper uninstall`, then move the hidden folder `~/.vincennes` to the Trash.
2. In Vincennes, open Settings and choose Remove next to your API key.
3. Quit Vincennes and move it to the Trash.
4. To delete your data as well, move `~/Library/Containers/io.github.cartychris.vincennes` to the Trash. This also deletes any Venice chats that exist only in the app.
5. If you no longer need the API key, delete it on Venice's site.
