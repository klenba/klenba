# Spec Delta

## ADDED Requirements

### Requirement: Request bodies
Both servers SHALL refuse a request body over its route's limit with 413, without ever holding more of it than the limit. The limit is 16 MiB for a JSON body; an upload's is in `chunk-storage`'s "Chunk upload". A body whose declared length is over the limit SHALL be refused by that length alone. A body without a declared length SHALL be read only until it passes the limit. A refused body SHALL NOT prevent the client's next request on the same connection from being answered.

#### Scenario: A declared length over the limit
- **WHEN** an anonymous client sends `POST /v1/login` declaring a 64 MiB body
- **THEN** the server answers 413, and requests beside it are answered as usual

#### Scenario: No declared length
- **WHEN** a client sends a JSON body over 16 MiB without a declared length
- **THEN** the server answers 413, having read no more than the limit and a little over
