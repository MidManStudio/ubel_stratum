/* The C side of ffi_07_cstrings.ubl: strings in (the c"..." literals of the Ubel side), a registry lookup like the
   engine's name lookups, and a name handed back through an out-buffer with a capacity. Fixed-width types and size_t
   only, so the same file is right at 32 and at 64 bits. */
#include <stddef.h>
#include <stdint.h>
#include <string.h>

/* The length of a NUL-terminated string, the byte at an index (the NUL included), and equality. */
size_t cs_len(const char *s) { return strlen(s); }
int32_t cs_byte(const char *s, size_t i) { return (unsigned char)s[i]; }
int32_t cs_equal(const char *a, const char *b) { return strcmp(a, b) == 0; }

static const char *const NAMES[] = { "Position", "Velocity", "Health" };
#define NAME_COUNT 3

/* A name lookup, as the engine's: the index of a known name, -1 for an unknown one, -2 for a NULL name. */
int64_t cs_lookup(const char *name) {
    if (name == NULL) return -2;
    for (int64_t i = 0; i < NAME_COUNT; i++) {
        if (strcmp(name, NAMES[i]) == 0) return i;
    }
    return -1;
}

/* A name handed back through a buffer, as the engine does: the length of the name without its NUL. With `out` NULL
   nothing is written and the length is all that comes back (the two-call idiom); a capacity below length + 1 writes
   nothing and returns -2; a bad index returns -1. */
int64_t cs_name(int64_t index, uint8_t *out, size_t capacity) {
    if (index < 0 || index >= NAME_COUNT) return -1;
    size_t n = strlen(NAMES[index]);
    if (out == NULL) return (int64_t)n;
    if (capacity < n + 1) return -2;
    memcpy(out, NAMES[index], n + 1);
    return (int64_t)n;
}
