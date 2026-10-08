# Setting up releases

What a release ([server.md](server.md#releasing)) needs, set up once by the project's
owner. Each secret goes on the forge, in the repository's Settings, Actions, Secrets.

## Cloudflare: the downloads

1. In R2, create the bucket `klenba-downloads`.
2. In the bucket's settings, add the custom domain `dl.klenba.app`. Cloudflare makes its
   DNS record and certificate. Check it answers: `curl -I https://dl.klenba.app/`
   (404 is right while the bucket is empty).
3. In R2, create an API token with **Object Read & Write**, for the bucket
   `klenba-downloads` only. Set its access key ID and secret access key as the secrets
   `R2_ACCESS_KEY_ID` and `R2_SECRET_ACCESS_KEY`.
4. Set the account's ID (on the account's overview page) as the secret
   `CLOUDFLARE_ACCOUNT_ID`.

## Cloudflare: deploying the Worker

Create an API token from the template **Edit Cloudflare Workers**, limited to this
account and the zone `klenba.app`. Set it as the secret `CLOUDFLARE_API_TOKEN`.

## PostHog: the Worker's logs and traces

The Worker's `wrangler.toml` names two destinations, which must exist before a release
deploys it (`docs/server.md`, "Watch it on Cloudflare"):

1. Create a PostHog project, in the US or EU region. Its project token starts with
   `phc_` (Project settings, General). It can only send data in. Never use a personal
   API key (`phx_`), which can read the project.
2. In Cloudflare, under Workers & Pages, Observability, Destinations, add:
   - `posthog-logs`: type Logs, endpoint `https://<region>.i.posthog.com/i/v1/logs`;
   - `posthog-traces`: type Traces, endpoint `https://<region>.i.posthog.com/i/v1/traces`.

   Each has one custom header, `Authorization`, with the value `Bearer <project token>`.
   The token is kept there and nowhere else: never in the repository or a forge secret.

## The release key

One GPG key signs every release: the checksums, and the apt, dnf and pacman
repositories. Make it on a computer you trust, in a keyring of its own:

```sh
export GNUPGHOME="$(mktemp -d)"
gpg --batch --passphrase '' --quick-gen-key "klenba releases" rsa4096 sign never
gpg --armor --export "klenba releases" > packaging/klenba.asc
gpg --armor --export-secret-keys "klenba releases" > klenba-release-key.asc
gpg --fingerprint "klenba releases"
```

- Set the contents of `klenba-release-key.asc` as the secret `KLENBA_RELEASE_KEY`, keep
  a copy in your password manager, then delete the file and the keyring
  (`rm -rf klenba-release-key.asc "$GNUPGHOME"`).
- Commit `packaging/klenba.asc`, the public half, and put the fingerprint in the
  [client guide](client.md#install).

The key has no passphrase: the forge's secret store is what protects it. It is RSA
rather than Ed25519 so that older rpm versions can check it.

## GitHub: the Homebrew tap

1. Create the public repository `klenba/homebrew-klenba`, empty.
2. Create a fine-grained personal access token with **Contents: Read and write** on
   that repository alone. Set it as the secret `HOMEBREW_TAP_TOKEN`.

The tap holds only the formula; every file it downloads is on `dl.klenba.app`.
