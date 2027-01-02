//! The cache plan and the adapter's placement rule are one contract.
//!
//! P1.39: the compiler used to answer "can this message carry a cache marker"
//! with its own predicate, structurally different from the adapter's. That let
//! a change on either side leave both suites green. `replen-context` depends on
//! `replen-provider`, so there is now one function,
//! [`replen_base::replen_provider::cache_breakpoint_placeable`], and both the plan and the
//! messages adapter's `check` call it.
//!
//! This file is the compiler's half of the proof. It reads
//! [`replen_base::replen_provider::testing::breakpoint_shapes`] - the same table the adapter's
//! matrix test reads - compiles each shape as the only transcript message, and
//! asserts the plan the table names. A local predicate reintroduced in the
//! compiler, or a shape the plan answers differently, reds here even when the
//! adapter's own test stays green.

use replen_base::replen_context::{Compiler, FORMAT, Input, Limits};
use replen_base::replen_provider::testing::breakpoint_shapes;
use replen_base::replen_provider::{CacheBreakpoint, Message};

type Fallible = Result<(), Box<dyn std::error::Error>>;

#[test]
fn the_cache_plan_answers_every_placement_shape() -> Fallible {
    let compiler = Compiler::new(Limits::default())?;
    for shape in breakpoint_shapes() {
        let label = shape.name;
        let input = Input::new().with_history(vec![shape.message.clone()]);
        let request = compiler.compile(&input)?;

        // The system section always carries the format line, so the shape is
        // message 1 and message 0 is the stable message. Assert both before
        // reading the plan: a shape the compiler dropped would otherwise pass
        // a "no rolling boundary" expectation for the wrong reason.
        assert_eq!(
            request.messages().len(),
            2,
            "`{label}`: the compiler did not carry the shape into the request"
        );
        assert_eq!(request.messages()[0], Message::system(FORMAT));
        assert_eq!(request.messages()[1], shape.message);

        let plan = request.cache_breakpoints();
        let expected: &[CacheBreakpoint] = if shape.placeable {
            &[CacheBreakpoint::after(0), CacheBreakpoint::after(1)]
        } else {
            &[CacheBreakpoint::after(0)]
        };
        assert_eq!(
            plan, expected,
            "`{label}`: the plan and the placement table disagree"
        );

        println!(
            "{:<36} placeable={:<5} plan={:?}",
            label,
            shape.placeable,
            plan.iter()
                .map(|boundary| boundary.message)
                .collect::<Vec<_>>()
        );
    }
    Ok(())
}
