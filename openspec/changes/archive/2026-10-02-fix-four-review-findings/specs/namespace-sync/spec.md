# Spec Delta

## MODIFIED Requirements

### Requirement: Tree rules
The server SHALL enforce, for every operation, that:
- the parent is the root or a live folder (`parent_missing`, `parent_not_folder`);
- the root is never created as an entry: it always exists (`exists`);
- no other live entry in the same folder has the same name tag (`name_taken`);
- a `move` does not place an entry inside itself or its own subtree (`cycle`);
- a folder being deleted has no live children (`not_empty`);
- an entry's kind never changes (`kind_changed`).

#### Scenario: Same name from two devices
- **WHEN** two devices create entries with the same name tag in one folder
- **THEN** the first succeeds and the second fails with `name_taken`

#### Scenario: Move a folder into its own child
- **WHEN** a folder is moved into one of its descendants
- **THEN** the move fails with `cycle`

#### Scenario: Edit beats delete
- **WHEN** a device deletes a folder's known children and then the folder, while another device has meanwhile added a file to it
- **THEN** the known children are deleted, the folder's delete fails with `not_empty`, and the folder remains with the new file

#### Scenario: Child of a file
- **WHEN** an entry is created with a file as its parent
- **THEN** it fails with `parent_not_folder`

#### Scenario: Creating the root
- **WHEN** a commit creates an entry whose ID is the root's
- **THEN** it fails with `exists`, and the changes feed never carries an entry with the root's ID
