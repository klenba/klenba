## ADDED Requirements

### Requirement: Version on Cloudflare
A server on Cloudflare SHALL answer `GET /v1/health` with `{"status": "ok", "version": "<commit>"}`, where `<commit>` is the git commit it was built from, abbreviated, with `-dirty` appended when it was built from a tree with uncommitted changes to tracked files, or `unknown` when it was built without git. The health check SHALL stay public.

#### Scenario: What is deployed
- **WHEN** the Worker built from commit `8c57aad` with no uncommitted changes is deployed and someone runs `curl https://api.klenba.app/v1/health`
- **THEN** the answer is 200 `{"status": "ok", "version": "8c57aad"}`

#### Scenario: Deployed with uncommitted changes
- **WHEN** the Worker is deployed from a tree at commit `8c57aad` with an uncommitted change to a tracked file
- **THEN** its health answer's `version` is `8c57aad-dirty`
