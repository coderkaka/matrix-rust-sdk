Add `Room::get_state_event_raw`, mirroring the existing
`Room::send_state_event_raw`. It reads a specific room state event by its
event type and state key without requiring a strongly-typed Rust content
model, returning the full raw event as a JSON string (or `None` if the room
has no state event for that key). This is useful for reading custom /
app-specific state events that have no corresponding typed content struct.
