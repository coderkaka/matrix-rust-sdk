Add `Room::get_state_events_raw`, the plural companion to
`Room::get_state_event_raw`. It returns all state events of a given type in
the room (one full raw event JSON string per state key), reading from the
local state store, so clients can enumerate custom state events whose state
keys are not known up front.
