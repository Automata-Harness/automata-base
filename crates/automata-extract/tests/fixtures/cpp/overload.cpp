// Fixture: one name, two definitions. The outline must hold both.
//
// `load` is declared twice with different parameter lists. A qualified name
// alone cannot tell them apart, so the key carries the parameter list; a
// grammar that collapsed them here would give the graph one row standing for
// two definitions.
#include <functional>
#include <string>

/// Loads a number.
int load(int value) { return value; }

/// Loads a string.
std::string load(const std::string& value) { return value; }

// The return type is not the parameter list, and this pair is the shape that
// tells the two apart. `std::function<void(int)>` carries a parenthesised
// function type of its own, and it is the declaration's *first* child, so a
// walk in document order meets `(int)` before the declarator. Both overloads
// would then read `int` as their parameters, `overloaded_names` would see one
// shape, append nothing, and the two rows would collapse - the defect, reached
// through the return type alone.
std::function<void(int)> apply(double d);

std::function<void(int)> apply(char c);
