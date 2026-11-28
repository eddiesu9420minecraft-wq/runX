int printf(const char *, ...);
static long long a[6000];
int main(void) {
    long long n = 6000, seed = 12345;
    for (long long i = 0; i < n; i++) { seed = (seed * 1103515245 + 12345) % 2147483648LL; a[i] = seed % 100000; }
    for (long long i = 0; i < n; i++)
        for (long long j = 0; j < n - 1 - i; j++)
            if (a[j] > a[j + 1]) { long long t = a[j]; a[j] = a[j + 1]; a[j + 1] = t; }
    long long sum = 0;
    for (long long i = 0; i < n; i++) sum += a[i];
    printf("%lld\n%lld\n%lld\n", a[0], a[n - 1], sum);
    return 0;
}
