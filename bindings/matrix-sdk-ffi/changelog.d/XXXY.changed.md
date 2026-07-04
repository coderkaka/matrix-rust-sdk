Custom message types (`msgtype`s outside the `m.*` set) are no longer dropped
by `default_event_filter`, so they reach clients as `MessageType::Other` and
each client can decide in its own item factory whether to render them.
Previously the FFI layer chained `default_event_filter` in front of any
client-supplied timeline filter, which silently discarded all custom message
types with no way to opt out.
