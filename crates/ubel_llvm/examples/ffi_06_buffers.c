/* The C side of ffi_06_buffers.ubl: buffers in both directions, the two-call idiom (a NULL buffer asks for the count),
   a scalar out-pointer, pointers to pointers and to handles. Fixed-width types and size_t only, so the same file is
   right at 32 and at 64 bits. */
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>

/* An in-buffer: bytes and a length. */
uint64_t buf_sum_bytes(const uint8_t *bytes, size_t len) {
    uint64_t s = 0;
    for (size_t i = 0; i < len; i++) s += bytes[i];
    return s;
}

/* An in-buffer of doubles. */
double buf_sum_doubles(const double *xs, size_t n) {
    double s = 0;
    for (size_t i = 0; i < n; i++) s += xs[i];
    return s;
}

/* An out-buffer with a capacity: the squares of 0 .. n-1. Returns how many were written, or -1 when the capacity is too
   small (the engine's BufferTooSmall). */
int64_t buf_squares(uint64_t *out, size_t capacity, size_t n) {
    if (capacity < n) return -1;
    for (size_t i = 0; i < n; i++) out[i] = (uint64_t)i * (uint64_t)i;
    return (int64_t)n;
}

/* The two-call idiom: the even numbers below `limit`. With `out` NULL nothing is written and the count comes back; with a
   buffer the numbers are written (-1 when it is too small) and the count comes back too. */
int64_t buf_evens(uint32_t limit, uint32_t *out, size_t capacity) {
    size_t count = ((size_t)limit + 1) / 2;
    if (out == NULL) return (int64_t)count;
    if (capacity < count) return -1;
    for (size_t i = 0; i < count; i++) out[i] = (uint32_t)(2 * i);
    return (int64_t)count;
}

/* A scalar out-pointer: the quotient is returned, the remainder is written when `rem` is not NULL. */
int64_t buf_divmod(int64_t a, int64_t b, int64_t *rem) {
    if (b == 0) return 0;
    if (rem != NULL) *rem = a % b;
    return a / b;
}

/* A pointer to pointers: out[i] points i * step bytes into base. */
void buf_fill_ptrs(const uint8_t **out, size_t n, const uint8_t *base, size_t step) {
    for (size_t i = 0; i < n; i++) out[i] = base + i * step;
}

/* A pointer to handles: an opaque struct behind a pointer, made and freed in C, and an array of those pointers. */
typedef struct Box { int64_t v; } Box;

Box *buf_box_new(int64_t v) {
    Box *b = (Box *)malloc(sizeof *b);
    b->v = v;
    return b;
}
int64_t buf_boxes_sum(Box *const *boxes, size_t n) {
    int64_t s = 0;
    for (size_t i = 0; i < n; i++) s += boxes[i]->v;
    return s;
}
void buf_box_free(Box *b) { free(b); }
