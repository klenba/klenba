# Using klenba

klenba keeps a folder of your files in sync between your computers through a server
you or someone you trust runs. Everything is encrypted on your computer before it
leaves, so the server stores data it cannot read. This guide covers your account (signing
up, keeping your recovery key, signing in other computers, what to do if you forget your
password) and [syncing your folder](#syncing-your-folder).

## Install

klenba runs on macOS (Apple silicon and Intel) and on Linux (x86_64 and aarch64). Each
release is published at `https://dl.klenba.app`, signed with klenba's release key,
`https://dl.klenba.app/klenba.asc`, whose fingerprint is:

    5CB2 9F0B B188 43D8 B76C  41B0 4CA2 0C67 FC79 F12B

### macOS

With [Homebrew](https://brew.sh):

```sh
brew install klenba/klenba/klenba
```

`brew upgrade` brings later releases.

### Debian and Ubuntu

Add klenba's repository and key once, then install:

```sh
sudo install -d -m 0755 /etc/apt/keyrings
sudo curl -fsSLo /etc/apt/keyrings/klenba.asc https://dl.klenba.app/klenba.asc
echo "deb [signed-by=/etc/apt/keyrings/klenba.asc] https://dl.klenba.app/apt stable main" | sudo tee /etc/apt/sources.list.d/klenba.list
sudo apt update
sudo apt install klenba
```

`sudo apt upgrade` brings later releases.

### Fedora

Add klenba's repository once, then install. dnf asks to import klenba's key the first
time:

```sh
sudo curl -fsSLo /etc/yum.repos.d/klenba.repo https://dl.klenba.app/rpm/klenba.repo
sudo dnf install klenba
```

`sudo dnf upgrade` brings later releases.

### Arch and Omarchy

Add klenba's key and repository once, then install:

```sh
curl -fsSL https://dl.klenba.app/klenba.asc | sudo pacman-key --add -
sudo pacman-key --lsign-key 5CB29F0BB18843D8B76C41B04CA20C67FC79F12B
printf '\n[klenba]\nServer = https://dl.klenba.app/arch/$arch\n' | sudo tee -a /etc/pacman.conf
sudo pacman -Syu klenba
```

`sudo pacman -Syu` brings later releases.

### Checking a download yourself

Each release's files are also at `https://dl.klenba.app/releases/<version>/`: a tarball
per platform, and `SHA256SUMS` with its signature, `SHA256SUMS.asc`. To check a tarball
against them, with klenba's key imported (`curl -fsSL https://dl.klenba.app/klenba.asc |
gpg --import`):

```sh
gpg --verify SHA256SUMS.asc SHA256SUMS
sha256sum --check --ignore-missing SHA256SUMS
```

On macOS, install with Homebrew rather than from a tarball: macOS keeps a downloaded
program from running until you allow it in System Settings.

### If you built klenba yourself

Install as above, then remove your own copy: `cargo uninstall klenba-client` if you
installed it with cargo, or delete the file if you copied it somewhere such as
`~/.local/bin`. A copy left earlier in your PATH would run instead of the installed one.
Then run `klenba start` again, so the background sync runs the installed klenba.

## Sign up

Your server's admin gives you an invite code. Then:

```sh
klenba signup https://files.example.org 3f9c2a7e5b1d4c8f9e0a6b2d7c4e1f8a
```

Leave the code off and klenba asks for it instead, which keeps it out of the list of
running programs that others on the computer can see. klenba asks for a new password
twice. It must be hard to guess (see [Choosing a password](#choosing-a-password)).

## Your recovery key

During signup klenba shows **24 words**. They are your recovery key: the only way back
into your account if you forget your password. **Nobody can recover your account for
you, not even your server's admin**, because the server never has your keys.

- Write the words down, on paper, and keep them somewhere safe and private.
- klenba asks for three of them back before it creates your account, to make sure
  you have them. If you stop before that, nothing is created and the invite still works.
- The words are never stored anywhere, so they can't be shown again. If you lose them
  while you still know your password, make new ones:

```sh
klenba recovery-key
```

The old words stop working as soon as the new ones are in place.

## Sign in other computers

```sh
klenba login https://files.example.org bob
```

Each computer is a separate device on your account. See them, and sign out one you've
lost from any other:

```sh
klenba devices
klenba devices revoke 7c41e2a9
```

`revoke` takes the first 6 or more characters of a device's ID, as shown by
`klenba devices`.

## Forgot your password

On any computer, with your 24 words:

```sh
klenba recover https://files.example.org bob
```

Type or paste the words (any case; the first 4 letters of each word are enough), then
choose a new password. Your other computers stay signed in; check `klenba devices` in
case one of them is why you are recovering.

## Change your password

```sh
klenba password
```

## Where your keys are kept

A signed-in computer needs its keys to sync without asking for your password. klenba
keeps them in your system's keychain: the macOS Keychain, or GNOME Keyring or KWallet
on Linux. Your keys never go into klenba's own files.

A computer with no keyring, such as a headless Linux server, can keep them in a file
readable only by you instead. klenba never does this silently; you ask for it:

```sh
klenba login https://files.example.org bob --key-file
```

Anyone who can read that file, or a backup of it, can decrypt your data. Prefer the
keychain wherever there is one.

## Choosing a password

Your server stores what an attacker would need to try guessing your password, so it
must be hard to guess. klenba checks every new password and refuses weak ones,
explaining why. Common words with a number, your name, your username or the server's
name are all refused. What works best is **four or more random words**, such as
`plinth marmot cider oboe`: long, easy to remember, and hard to guess.

## Syncing your folder

Each computer syncs one folder: `~/Klenba` unless you choose another before its first
sync.

```sh
klenba folder
klenba folder ~/Documents/Shared
```

The first shows the folder; the second chooses it. After a computer has synced once, its
folder cannot be moved.

Then, whenever you want the folder and the server to agree:

```sh
klenba sync
```

It uploads what changed here, downloads what changed on your other computers, and prints
a short summary. At a terminal it also shows how far it has got as it goes: the files read,
the pieces uploaded and the files downloaded so far. Renames and moves are sent as moves, and a file already on the server is
never uploaded twice: a second computer that already has the same files adopts them on its
first sync. Files that did not change since the last sync are not even read.

A sync that stops part way, because the computer went to sleep or lost power or you
pressed Ctrl-C, is finished by the next one. A download is written next to the folder's
files and only moved into place once complete, so you never see half a file.

### When both sides changed a file

If a file was edited here and on another computer since the last sync, both versions are
kept. The other computer's version keeps the name; yours is saved next to it as a
**conflicted copy**, such as `report (conflicted copy, laptop 2026-09-29).pdf`, and the
summary names it. Look at both and keep what you want; the copy syncs like any other file.

An edit always wins over a deletion: a file you edited that was deleted elsewhere comes
back, and so does one edited elsewhere that you deleted.

### Deleting many files

If a sync would delete more than 25 files and folders, or at least 5 that are more than a
fifth of everything synced, it stops first. At a terminal it lists them and asks
`Delete these N files and folders? [y/N]`. In a script it changes nothing and exits with an
error; if the deletions are what you meant, run:

```sh
klenba sync --allow-deletes
```

If the folder is missing, can't be read, or is suddenly empty on what looks like a
different disk (an external drive that isn't connected), klenba refuses to sync at all,
since that would delete everything everywhere. Reconnect the drive or put the folder back.

### What is not synced

- **Ignored**, silently: `.DS_Store`, `._*`, `*.swp`, `~$*`, `Thumbs.db`, `desktop.ini`,
  and the folder's own `.klenba` directory, which holds downloads in progress. Since some
  computers ignore case, anything at the top of the folder named `.klenba` in any case is
  never synced either way.
- **Skipped** with a warning, and the command exits with an error so scripts notice: names
  that could not exist on every computer (with `: * ? " < > | \`, ending in a space or a
  dot, or reserved on Windows such as `CON`), symbolic links, special files, files klenba
  isn't allowed to read, and folders it isn't allowed to list. Everything else syncs as
  usual. `klenba sync` gives one line per reason, with how many and an example, such as
  `not synced, symbolic links are not synced: 3572 items, such as Code/app/.bin/tsc`;
  `klenba sync --skipped` lists every one.
- **Kept as last synced**, when something skipped was synced before: a file replaced by
  a symbolic link, renamed to a name another computer can't use, or no longer readable,
  or anything in a folder that can't be listed. klenba never takes that for a deletion.
  The server and your other computers keep the version last synced, and changes from
  other computers wait rather than replace it here. Its line ends with
  `the server keeps its last synced version`. Once it can be synced again, the next sync
  takes it up as if it had been unchanged meanwhile: a change on both sides keeps both
  versions, as usual.
- A file that changes while it is being read, such as one still downloading in your
  browser, waits for the next sync.

Names are compared the way macOS compares them: `Report.pdf` and `report.pdf` are the same
name. Two files whose names differ only in case, which Linux allows, sync as one file and
a conflicted copy.

## Getting files back

The server keeps every version of every file, including files you deleted, and klenba can
show them and put them back. Give it a path inside your klenba folder, absolute or relative
to where you are; it doesn't need to exist any more.

```sh
klenba history ~/Klenba/docs/report.pdf
```

lists a file's versions, newest first: its number, when it was saved in your local time,
which computer saved it, and its size. Renames and the deletion show between them. For a
folder, it lists what changed inside it, and when:

```sh
klenba history ~/Klenba/Photos
```

```text
Changes in Photos, newest first:
  2026-09-30 13:34  omarchy  deleted 212 files
  2026-09-29 18:40  macbook  added 12 files, changed 3 files
```

Without a path it shows your whole folder. It shows the latest 20 lines; add `--all` for
everything.

To put something back:

```sh
klenba restore ~/Klenba/docs/report.pdf --version 2
klenba restore ~/Klenba/docs/old-notes.txt
klenba restore ~/Klenba/Photos --at "2026-09-30 13:34"
```

- `--version N` puts a file back to version N from `klenba history`.
- With nothing else, a file that was deleted comes back as its last version.
- `--at` puts a file, or a folder with everything in it, back as it was just before that
  time. A time copied from `klenba history` gives you the folder just before that change:
  the example above brings the 212 photos back.

A restore never deletes or moves anything. Where a file is now, the old content goes back
in its place, and what it replaces stays in the history, so you can restore that too.
What is missing comes back, and anything added since is left alone. A file moved elsewhere
since comes back as a copy at its old place.

A restore always shows what it will do and asks first. In a script, add `--yes`:

```sh
klenba restore ~/Klenba/Photos --at "2026-09-30 13:34" --yes
```

It syncs before and after, so changes not yet synced are saved as versions first, and your
folder shows the result when it finishes. Your other computers get it with their next sync.
Nothing is uploaded again: the old content is still on the server. klenba never removes old
versions, so history goes back to the start. A server from before history existed says it
needs updating.

## Looking through your history

`klenba history` and `klenba restore` need a path, a version number or a time. To look
around instead, open the history in your terminal:

```sh
klenba tui
```

It shows your klenba folder as it has been over time: the files and folders in it, and
the ones that were deleted, marked `(deleted)`. Choose a file to see its versions, or a
folder to see what changed in it and when. They are the lists `klenba history` prints, so
the version numbers are the same. It needs a terminal, so a script uses `klenba history`
and `klenba restore`.

The screen appears at once and says it is loading while your history is fetched, which
can take several seconds the first time on a large folder. `q` leaves while it loads.

| Key | What it does |
|---|---|
| up, down | Choose a file or folder, or a line of its versions or changes |
| enter, right | Open a folder; choose a file's versions |
| tab | Move between the list and the versions or changes of what is chosen |
| left, backspace | Go back up |
| enter, on a version or a change | Restore it |
| `r` | Fetch the history again, to see what other computers saved since |
| `1`, `2` | Switch between the history and the status |
| `q`, ctrl-c | Leave |

To put something back, choose its version, or the change you want to undo in a folder,
and press enter. It shows what the restore will do, the same words `klenba restore` shows,
and does nothing until you press `y`; `n` or escape leaves everything as it was. It is the
same restore as the command: it syncs first and after, never deletes or moves anything,
and keeps what it replaces in the history. If a path changed on the server in the
meantime, it is listed as not restored, and you can restore it again. If you leave with
ctrl-c while a restore is running, the next sync finishes it.

The status shows what `klenba status` and `klenba devices` show: your account, this
computer, the storage used, the background sync, and your computers with when each was
last seen. It only shows; to revoke a computer, use `klenba devices revoke`. When the
server can't be reached it says so and keeps the last status it had.

## Running in the background

`klenba sync` syncs once. To keep your folder in sync all the time, let klenba run in the
background:

```sh
klenba start
```

From then on, a change in your folder reaches the server within seconds, and changes from
your other computers arrive the same way. It starts again whenever you log in. To turn it
off:

```sh
klenba stop
```

On Linux this is a systemd user service; on macOS, a launch agent. Both run as you, so
your keychain works as it does for `klenba sync`. You can still run `klenba sync` any
time: it waits for the background sync to finish what it is doing, then runs. To run the
background sync in a terminal instead, until you press Ctrl-C:

```sh
klenba daemon
```

### When it stops and waits

The background sync never guesses. When it can't go ahead, it waits and says why in
`klenba status`:

- **Paused: it would delete many files.** The same rule as for `klenba sync` (more than
  25 files and folders, or at least 5 that are more than a fifth of everything). If the
  deletions are what you meant, run `klenba sync --allow-deletes`; the background sync
  then carries on by itself.
- **Paused: the folder is missing**, for example an external drive that isn't connected.
  It carries on once the folder is back.
- **Offline, retrying.** The server can't be reached (a laptop between networks, the
  server restarting) or the keychain isn't unlocked yet. It retries by itself, every
  minute at most, and at once when something in your folder changes. It also notices the
  computer joining a network, such as Wi-Fi coming back, and retries within a couple of
  seconds.
- **Stopped: this computer was signed out**, for example revoked from another device.
  Sign in again, then run `klenba start`.

Files that can't be synced (see [What is not synced](#what-is-not-synced)) are in
`klenba status` too, one line per reason. `klenba status --skipped` lists every one.

### Logs

It writes a line for each sync that changed something, each conflicted copy, each reason
files newly couldn't be synced for (one line however many files share it) and each
pause, and nothing when there was nothing to do. On Linux they are in the journal
(`journalctl --user -u klenba`); on macOS, in `~/Library/Logs/klenba/daemon.log`.

### macOS: local network access

macOS keeps programs running in the background off your local network until you allow
them, and it only asks apps. So on macOS, `klenba start` puts a copy of klenba in a small
app, `~/Library/Application Support/klenba/klenba.app`, and the background sync runs that.

If your server is on your home network, macOS asks whether klenba may find devices on
your local network. Allow it; you can change it later in System Settings, Privacy &
Security, Local Network. While it isn't allowed, `klenba status` says so.

### A server with nobody logged in

On a Linux machine nobody logs into, such as a home server keeping its keys in a file
(`--key-file`), let your services run without a login session, once:

```sh
loginctl enable-linger
```

### After updating or moving klenba

`klenba --version` says which klenba this is: its version and the git commit it was built
from, such as `klenba 0.1.0 (8c57aad)`. A build with uncommitted changes adds `-dirty`,
and one built without git says `unknown`.

The background service runs the klenba program from where it was when you ran
`klenba start`. If you move it, or your package manager installs it somewhere else, run
`klenba start` again.

On Linux, an update in place reaches the background sync by itself. Within a few seconds
of the update, or once a sync under way finishes, it switches to the new version, and its
log says so (`journalctl --user -u klenba`). If the new program does not run, it keeps
running the version it has, and logs why. A background sync from a klenba older than
0.1.6 cannot do this: after updating from one, run `klenba start` once.

On macOS it runs its own copy, so run `klenba start` again after every update. macOS
may then ask for local network access again.

`klenba status` tells you when the background sync runs a different klenba from the one
you asked, and names the commit it runs. `klenba start` switches it over.

## Status and signing out

```sh
klenba status
klenba logout
```

`status` shows the account, this computer, the storage used and the background sync. It
also shows which commit this klenba and the server were built from, as
`Versions: this klenba 8c57aad, server 1a2b3c4`. The server's is `unknown` when it can't
be reached or doesn't say.

`logout` signs this computer out on the server, then stops the background sync and removes
its keys, settings and sync state. Your files stay in the folder; after signing in again, the next sync adopts them
without uploading anything again.
If the server can't be reached, it changes nothing; `klenba logout --force` removes
the local keys anyway, and you then revoke the device from another computer.

## Exit codes

klenba exits with 0 when a command succeeds. Otherwise the code says what went wrong, so a
script can tell, for example, a sync waiting for confirmation from a server that is down:

| Code | Meaning |
|---|---|
| 1 | Something else went wrong, such as a local file that can't be written |
| 2 | The command was given something it can't use |
| 3 | Wrong password, recovery key or admin token |
| 4 | This computer isn't signed in |
| 5 | This computer is already signed in |
| 6 | The keychain or key file couldn't be used |
| 7 | The server refused the request |
| 8 | The server couldn't be reached or failed; try again later |
| 9 | A sync stopped before deleting many files; see [Deleting many files](#deleting-many-files) |
| 10 | The synced folder is missing, unreadable, or needs something put back |
| 11 | You stopped the command |
