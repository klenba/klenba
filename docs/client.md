# Using klenba

klenba keeps a folder of your files in sync between your computers through a server
you or someone you trust runs. Everything is encrypted on your computer before it
leaves, so the server stores data it cannot read. This guide covers your account: signing up,
keeping your recovery key, signing in other computers, and what to do if you forget
your password.

> Syncing files is not in this version yet. It arrives in the next release.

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

## Status and signing out

```sh
klenba status
klenba logout
```

`logout` signs this computer out on the server, then removes its keys and settings.
If the server can't be reached, it changes nothing; `klenba logout --force` removes
the local keys anyway, and you then revoke the device from another computer.
