//! The whole app, driven by keys against a fake GitHub on this machine.
//!
//! The tests are in `tests/flows`: each starts revu as it starts for you
//! (the real services, GitHub adapters and client, pointed at `wiremock`),
//! presses keys, takes GitHub's answers in, and checks what's drawn and
//! what reached GitHub. Nothing reaches the real GitHub, and nothing is
//! written to your config or cache. This file is empty: Cargo wants a
//! target besides the tests.
