fn main() {
    let limit: i64 = std::hint::black_box(1000);
    let mut total: i64 = 0;
    for i in 0..limit {
        if i % 3 == 0 {
            continue;
        }
        let mut j = 0;
        while j < i {
            total += j % 7;
            j += 1;
        }
        if total > 1_000_000_000 {
            break;
        }
    }
    println!("{total}");
}
