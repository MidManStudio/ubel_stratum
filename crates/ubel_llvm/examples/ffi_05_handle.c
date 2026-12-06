/* The C side of ffi_05_handle.ubl: an opaque struct behind a pointer, made, used and freed in C. */
#include <stdlib.h>

typedef struct Counter { long long n; } Counter;

Counter *c_counter_new(long long start) {
    Counter *c = (Counter *)malloc(sizeof *c);
    c->n = start;
    return c;
}
long long c_counter_add(Counter *c, long long by) {
    c->n += by;
    return c->n;
}
long long c_counter_get(const Counter *c) { return c->n; }
void c_counter_free(Counter *c) { free(c); }
