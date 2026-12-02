/* The C side of ffi_01_scalars.ubl: one function per scalar type that crosses the boundary. */
signed char c_neg8(signed char x) { return (signed char)(-x); }
unsigned char c_add_u8(unsigned char a, unsigned char b) { return (unsigned char)(a + b); }
short c_dbl16(short x) { return (short)(x * 2); }
unsigned short c_inc_u16(unsigned short x) { return (unsigned short)(x + 1); }
_Bool c_not(_Bool b) { return !b; }
int c_sum3(int a, int b, int c) { return a + b + c; }
unsigned int c_umax(void) { return 4294967295u; }
long long c_mul64(long long a, long long b) { return a * b; }
float c_halve(float x) { return x / 2.0f; }
double c_mix(double a, float b) { return a + (double)b; }
static int counter;
void c_bump(int by) { counter += by; }
int c_counter(void) { return counter; }
