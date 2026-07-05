Sync the fork-specific `io.element.agent.goal` room state event type
(alongside the existing `io.element.agent.choice_request` and
`io.element.agent.canvas.steps` entries) via the room list service's sliding
sync `required_state`, so room-level project/goal metadata reaches the local
store with sync instead of needing a server round-trip per read.
