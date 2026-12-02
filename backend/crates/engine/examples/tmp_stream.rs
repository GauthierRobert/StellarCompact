use stellar_engine::compat::double_to_string;
use stellar_engine::rng::DeterministicRng;
fn main() {
    let mut rng = DeterministicRng::from_seed(20_260_101);
    let mut out = String::new();
    for i in 0..200_000 {
        let bits = rng.next_long();
        let value = match i % 4 {
            0 => f64::from_bits(bits as u64),
            1 => rng.next_double() * 1e9,
            2 => (bits >> 40) as f64 / 1000.0,
            _ => rng.next_double() * 1e-6,
        };
        out.push_str(&format!("{:x} {}\n", value.to_bits(), double_to_string(value)));
    }
    std::fs::write(std::env::args().nth(1).unwrap(), out).unwrap();
}
