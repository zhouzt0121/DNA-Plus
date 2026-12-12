use super::sdat2img;

/// `dat-br` conversion: `dna dat-br <new.dat.br> [output.img]`.
/// All argument forms are handled by the shared sdat2img command,
/// including auto-discovery of the sibling transfer list.
pub fn run(args: &[String]) -> i32 {
    sdat2img::run(args)
}
