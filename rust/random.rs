use rand_mt::Mt;

// CPython seeds MT19937 with little-endian 32-bit words. random() consumes
// 27 high bits from one word and 26 from the next, even for a fixed delay.
pub fn generator(seed: u64) -> Mt {
    let words = [seed as u32, (seed >> 32) as u32];
    Mt::new_with_key(words.into_iter().take(if words[1] == 0 { 1 } else { 2 }))
}

pub fn draw(rng: &mut Mt) -> f64 {
    let high = u64::from(rng.next_u32() >> 5);
    let low = u64::from(rng.next_u32() >> 6);
    ((high << 26) | low) as f64 / (1_u64 << 53) as f64
}
