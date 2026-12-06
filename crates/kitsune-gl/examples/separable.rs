//! Measures linking vertex and fragment programs apart against linking them in pairs:
//! `separable <folder of program sources>` (as `KITSUNE_RECORD_PROGRAMS` leaves them).

fn main() {
    let dir = std::env::args().nth(1).expect("usage: separable <folder>");
    let mut renderer = kitsune_gl::Renderer::headless(1).expect("cannot start OpenGL");
    print!("{}", renderer.trial_separable(std::path::Path::new(&dir)));
}
