# Fixes for Issue #11874 Review Feedback

## Engine-side fixes (F1, F2, CodeRabbit)

- [ ] **F1**: Journal `StackEntryFinalize` when trigger entry is finalized in `assign_pending_trigger_entry_ability`
- [ ] **F2**: Journal scry look as information reveal (or detect in boundary check)
- [ ] **CodeRabbit**: Auto-pass settlement should carry priority-pass boundary witness
- [ ] **CodeRabbit**: Face-down permanent reveal on departure should be recorded

## Client-side fixes (F3, F4, F5, F6, F7)

- [ ] **F3**: Resolve latest eligible checkpoint against applied mutation order
- [ ] **F4**: Handle `windowClosed` outcome in debug restore
- [ ] **F5**: Update integration tests to expect no Undo after priority pass
- [ ] **F6**: Remove duplicate `is_actor_scoped_preference` logic, use engine authority
- [ ] **F7**: Address 16-step limit vs unlimited promise (update docs or increase limit)
