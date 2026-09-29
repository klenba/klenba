# Using klenba

klenba keeps a folder of your files in sync between your computers through a server
you or someone you trust runs. Everything is encrypted on your computer before it
leaves, so the server stores data it cannot read. This guide covers your account (signing
up, keeping your recovery key, signing in other computers, what to do if you forget your
password) and [syncing your folder](#syncing-your-folder).

## Sign up

Your server's admin gives you an invite code. Then:

```sh
klenba signup https://files.example.org 3f9c2a7e5b1d4c8f9e0a6b2d7c4e1f8a
```

klenba asks for a new password twice. It must be hard to guess (see
[Choosing a password](#choosing-a-password)).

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
a short summary. Renames and moves are sent as moves, and a file already on the server is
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
  and the folder's own `.klenba` directory, which holds downloads in progress.
- **Skipped** with a warning, and the command exits with an error so scripts notice: names
  that could not exist on every computer (with `: * ? " < > | \`, ending in a space or a
  dot, or reserved on Windows such as `CON`), symbolic links, and special files.
- A file that changes while it is being read, such as one still downloading in your
  browser, waits for the next sync.

Names are compared the way macOS compares them: `Report.pdf` and `report.pdf` are the same
name. Two files whose names differ only in case, which Linux allows, sync as one file and
a conflicted copy.

## Status and signing out

```sh
klenba status
klenba logout
```

`logout` signs this computer out on the server, then removes its keys, settings and sync
state. Your files stay in the folder; after signing in again, the next sync adopts them
without uploading anything again.
If the server can't be reached, it changes nothing; `klenba logout --force` removes
the local keys anyway, and you then revoke the device from another computer.
