-- Fixture: a small Luau module for the extractor's golden outline.

local Greeter = {}

--- The step a counter starts with.
local DEFAULT_STEP = 1

--- A counter that counts.
type Counter = {
    total: number,
    step: number,
}

--- A counter that has counted nothing.
local function new_counter(step: number): Counter
    return { total = 0, step = step }
end

--- Adds one step to a counter.
function Greeter.bump(counter: Counter)
    counter.total += counter.step
end

--- Says hello.
function Greeter.hello(name: string): string
    return "hi " .. name
end

--- Adds two numbers.
local function add(left: number, right: number): number
    return left + right
end

local counter = new_counter(DEFAULT_STEP)
Greeter.bump(counter)
print(add(counter.total, DEFAULT_STEP))
