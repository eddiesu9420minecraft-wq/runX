fn is_prime(n: i64) -> bool {
    if n < 2 {
        return false;
    }
    let mut d = 2;
    while d * d <= n {
        if n % d == 0 {
            return false;
        }
        d += 1;
    }
    true
}

fn main() {
    // black_box keeps LLVM from evaluating the whole program at compile time.
    let limit: i64 = std::hint::black_box(1_000_000);
    let mut count = 0;
    for n in 0..limit {
        if is_prime(std::hint::black_box(n)) {
            count += 1;
        }
    }
    println!("{count}");
}
