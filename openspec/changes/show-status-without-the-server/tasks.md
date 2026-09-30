# Tasks

## 1. Status without the server

- [x] 1.1 Make `klenba status` fall back to this computer's records when the server can't be reached: the username, server, device name and ID from the configuration, the background sync from its status file, and in place of the storage a line saying the server can't be reached and why; other failures unchanged; verify a test with the server stopped for the client-account "Server unreachable" scenario, and that the existing status tests (including a revoked device still failing) pass
