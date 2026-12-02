use ironcalc_base::types::CalculationFailure;
fn main() {
    let failure = CalculationFailure::NotEvaluated;
    let description = match failure {
        CalculationFailure::NotEvaluated => "not evaluated",
        _ => "calculation failed",
    };
    assert_eq!(description, "not evaluated");
    assert_eq!(failure.code(), "not_evaluated");
    assert_eq!(CalculationFailure::CircularReference.code(), "circular_reference");
    let text = failure.to_string();
    assert!(!text.is_empty());
    assert_ne!(text, format!("{failure:?}"));
    let error: Box<dyn std::error::Error> = Box::new(failure);
    assert_eq!(error.to_string(), text);
}
