# Spec Delta

## ADDED Requirements

### Requirement: Bytes a chunk may record are kept
An upload SHALL delete the bytes it stored only when it knows that no chunk records them: the bytes are not an envelope, another upload of the same chunk was recorded first, or recording them was refused as over quota. When recording them fails without such an answer, the upload SHALL fail with a server error and SHALL leave the bytes in the store. A chunk reported as stored SHALL be downloadable.

#### Scenario: The answer to recording is lost
- **WHEN** an upload stores its bytes, the chunk is recorded, and the answer that it was recorded is lost
- **THEN** the upload fails with a server error, the chunk is not reported missing, and a download returns the uploaded bytes

#### Scenario: Recording fails and nothing is recorded
- **WHEN** an upload stores its bytes, recording them fails with nothing recorded, and more than 24 hours pass
- **THEN** the chunk is reported missing, and its bytes are removed from the store as bytes no chunk records
