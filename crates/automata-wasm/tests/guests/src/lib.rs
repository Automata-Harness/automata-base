//! The guest fixtures the host tests instantiate.
//!
//! One module per fixture, selected by a feature, because a wasm build has one
//! exported world and nine tiny crates would be nine copies of the same
//! `Cargo.toml`. The built components are checked in under `tests/fixtures/`;
//! this crate is their source and the recipe is in `tests/fixtures/README.md`.
//!
//! Each module calls the host through the generated bindings, so the fixture
//! exercises the real WIT interface rather than a hand-written core module.

#[cfg(feature = "host-functions")]
mod host_functions {
    wit_bindgen::generate!({
        path: "../../../../wit",
        world: "tool-addon",
    });

    struct Addon;

    impl exports::automata::addon::tool::Guest for Addon {
        fn run(_arguments: String) -> Result<String, automata::addon::host::Refusal> {
            // One call per host function the tool world can reach from here.
            // `read-file` needs a granted root, so `granted-read` is its
            // fixture; the other seven are exercised here.
            let info = automata::addon::host::session_info();
            automata::addon::host::log(
                automata::addon::host::LogLevel::Info,
                &format!("{} {} {}", info.session, info.addon, info.workspace),
            )?;
            automata::addon::host::kv_set("key", "value")?;
            let _ = automata::addon::host::kv_get("key");
            automata::addon::host::emit_event("tick", "payload")?;
            let _ = automata::addon::host::call_tool("echo", "hello")?;
            automata::addon::host::render_block("block")?;
            Ok(String::from("done"))
        }
    }

    export!(Addon);
}

#[cfg(feature = "granted-tool")]
mod granted_tool {
    wit_bindgen::generate!({
        path: "../../../../wit",
        world: "tool-addon",
    });

    struct Addon;

    impl exports::automata::addon::tool::Guest for Addon {
        fn run(_arguments: String) -> Result<String, automata::addon::host::Refusal> {
            let answer = automata::addon::host::call_tool("echo", "hello")?;
            automata::addon::host::log(automata::addon::host::LogLevel::Info, &answer)?;
            Ok(answer)
        }
    }

    export!(Addon);
}

#[cfg(feature = "granted-read")]
mod granted_read {
    wit_bindgen::generate!({
        path: "../../../../wit",
        world: "tool-addon",
    });

    struct Addon;

    impl exports::automata::addon::tool::Guest for Addon {
        fn run(_arguments: String) -> Result<String, automata::addon::host::Refusal> {
            // Relative to the workspace the host was built over, and inside the
            // root the grant names.
            let text = automata::addon::host::read_file("inside.txt")?;
            automata::addon::host::log(automata::addon::host::LogLevel::Info, &text)?;
            Ok(text)
        }
    }

    export!(Addon);
}

#[cfg(feature = "denied-read")]
mod denied_read {
    wit_bindgen::generate!({
        path: "../../../../wit",
        world: "tool-addon",
    });

    struct Addon;

    impl exports::automata::addon::tool::Guest for Addon {
        fn run(_arguments: String) -> Result<String, automata::addon::host::Refusal> {
            // The grant in the test names no root, so this is the typed denial
            // the host returns rather than a trap.
            automata::addon::host::read_file("secret.txt")?;
            Ok(String::new())
        }
    }

    export!(Addon);
}

#[cfg(feature = "fuel-loop")]
mod fuel_loop {
    wit_bindgen::generate!({
        path: "../../../../wit",
        world: "tool-addon",
    });

    struct Addon;

    impl exports::automata::addon::tool::Guest for Addon {
        fn run(_arguments: String) -> Result<String, automata::addon::host::Refusal> {
            // Deliberately never returns. The host's fuel budget is the only
            // thing that stops it, and the test asserts the host survives.
            loop {
                std::hint::spin_loop();
            }
        }
    }

    export!(Addon);
}

#[cfg(feature = "output-flood")]
mod output_flood {
    wit_bindgen::generate!({
        path: "../../../../wit",
        world: "tool-addon",
    });

    struct Addon;

    impl exports::automata::addon::tool::Guest for Addon {
        fn run(_arguments: String) -> Result<String, automata::addon::host::Refusal> {
            // One block larger than the test's output budget. The refusal is
            // propagated, so the host sees the typed limit as the run's answer.
            let block = "x".repeat(256);
            automata::addon::host::render_block(&block)?;
            Ok(String::new())
        }
    }

    export!(Addon);
}

#[cfg(feature = "command-echo")]
mod command_echo {
    wit_bindgen::generate!({
        path: "../../../../wit",
        world: "command-addon",
    });

    struct Addon;

    impl exports::automata::addon::command::Guest for Addon {
        fn run(arguments: Vec<String>) -> Result<String, automata::addon::host::Refusal> {
            Ok(arguments.join(" "))
        }
    }

    export!(Addon);
}

#[cfg(feature = "render-upper")]
mod render_upper {
    wit_bindgen::generate!({
        path: "../../../../wit",
        world: "render-addon",
    });

    struct Addon;

    impl exports::automata::addon::render::Guest for Addon {
        fn render_block(block: String) -> Result<String, automata::addon::host::Refusal> {
            Ok(block.to_uppercase())
        }
    }

    export!(Addon);
}

#[cfg(feature = "event-record")]
mod event_record {
    wit_bindgen::generate!({
        path: "../../../../wit",
        world: "event-addon",
    });

    struct Addon;

    impl exports::automata::addon::event::Guest for Addon {
        fn on_event(name: String, payload: String) -> Result<(), automata::addon::host::Refusal> {
            automata::addon::host::log(
                automata::addon::host::LogLevel::Info,
                &format!("{name}:{payload}"),
            )?;
            Ok(())
        }
    }

    export!(Addon);
}
