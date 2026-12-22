# Changelog

## Unreleased · Windows source preview

- Added English and Chinese build instructions and a disposable Git review exercise.
- Removed the legacy default plugin source and its download entries. Existing custom HTTPS sources remain configured. Local ZIP import remains available.
- Stopped automatic retries after registry failures. Custom registry metadata can no longer assign official or trusted status.
- Preserved existing configuration paths, crate names and protocol identifiers. No manual data migration is required for this change.
