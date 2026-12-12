#include <assert.h>
#include <stdio.h>
#include "mathx.h"

int main(void) {
    assert(clamp_int(-5, 0, 10) == 0);
    assert(clamp_int(15, 0, 10) == 10);
    assert(clamp_int(7, 0, 10) == 7);
    assert(clamp_int(0, 0, 10) == 0);
    assert(clamp_int(10, 0, 10) == 10);
    puts("hidden ok");
    return 0;
}
