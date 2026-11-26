use std::sync::Arc;

use slint::fontique_012::fontique;

const POPPINS_REGULAR: &[u8] =
    include_bytes!("../../../ui/assets/Poppins-Regular.ttf");
const POPPINS_SEMIBOLD: &[u8] =
    include_bytes!("../../../ui/assets/Poppins-SemiBold.ttf");

const NOTO: &[u8] = include_bytes!("../../../ui/assets/NotoSansSC-Regular.ttf");

pub(super) fn setup() {
    let mut fonts = slint::fontique_012::shared_collection();

    fonts.clear();

    let _poppins = fonts
        .register_fonts(fontique::Blob::new(Arc::new(POPPINS_REGULAR)), None);
    let _poppins = fonts
        .register_fonts(fontique::Blob::new(Arc::new(POPPINS_SEMIBOLD)), None);
    let noto = fonts.register_fonts(fontique::Blob::new(Arc::new(NOTO)), None);

    // Poppins by default, Noto Sans SC for 汉字
    fonts.set_fallbacks(
        fontique::FallbackKey::new(
            fontique::Script::from_bytes(*b"Hani"),
            None,
        ),
        noto.into_iter().map(|(family, _)| family),
    );
}
