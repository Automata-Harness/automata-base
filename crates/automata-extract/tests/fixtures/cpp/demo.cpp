// Fixture: a small C++ file for the extractor's golden outline.
#include <string>

#include "demo.hpp"

#define MAX_COUNT 10

namespace demo {

/// A counter that counts.
class Counter {
public:
    /// A counter that has counted nothing.
    explicit Counter(int step);

    /// Adds one step.
    void bump();

    int total() const;

private:
    int step_;
    int total_;
};

Counter::Counter(int step) : step_(step), total_(0) {}

void Counter::bump() { total_ += step_; }

int Counter::total() const { return total_; }

/// Adds two numbers.
int add(int left, int right) {
    return left + right;
}

struct Point {
    int x;
    int y;
};

enum Mode { Fast, Slow };

using Count = int;

int run() {
    Counter counter(1);
    counter.bump();
    return add(counter.total(), MAX_COUNT);
}

}  // namespace demo
