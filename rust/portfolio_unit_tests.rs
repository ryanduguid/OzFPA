use std::fs;

use super::{
    open_canonical_directory, population_deviation,
    skills::{SKILL, read_skill, verify_skill_source},
};

#[test]
fn deviation_rounds_the_square_root_directly_at_subnormal_ties() {
    let unit = f64::from_bits(1);
    assert_eq!(population_deviation(&[0.0, unit]).to_bits(), 0);
    assert_eq!(population_deviation(&[unit, 4.0 * unit]).to_bits(), 2);
}

#[test]
fn deviation_avoids_intermediate_underflow_and_overflow() {
    // Exact reference results from statistics.pstdev on the same binary64 inputs.
    assert_eq!(
        population_deviation(&[1.0, 2.0, 3.0]),
        0.816_496_580_927_726
    );
    assert_eq!(
        population_deviation(&[1e-280, 2e-280, 3e-280]),
        8.164_965_809_277_26e-281
    );
    assert_eq!(
        population_deviation(&[1e250, 2e250, 3e250]),
        8.164_965_809_277_26e249
    );
    assert_eq!(population_deviation(&[-1e308, 1e308]), 1e308);
}

#[test]
fn changed_skill_source_is_rejected_after_agreement() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().canonicalize().unwrap();
    let file = source.join(SKILL);
    fs::write(&file, b"agreed contents").unwrap();
    let directory = open_canonical_directory(&source).unwrap();
    let bytes = read_skill(&directory).unwrap();
    verify_skill_source(&source, &directory, &bytes).unwrap();

    fs::remove_file(&file).unwrap();
    fs::write(&file, b"new contents").unwrap();
    assert!(
        verify_skill_source(&source, &directory, &bytes)
            .unwrap_err()
            .contains("skill source file changed")
    );
}
