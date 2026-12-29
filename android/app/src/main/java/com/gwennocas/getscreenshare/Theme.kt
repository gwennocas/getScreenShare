package com.gwennocas.getscreenshare

import android.content.Context
import android.content.res.Configuration
import android.graphics.Typeface

/** Os mesmos estilos do app de desktop (renderer/style.css). */
class Palette(
    val id: String,
    val label: String,
    val style: Int,
    val bg: Int,
    val surface: Int,
    val line: Int,
    val text: Int,
    val muted: Int,
    val accent: Int,
    val onAccent: Int,
    val heading: Int = text,
    val eyebrow: Int = muted,
    val live: Int = accent,
    val error: Int,
    val danger: Int,
    val onDanger: Int,
    val round: Int = 12,
    val mono: Boolean = false,
)

private fun c(rgb: Long) = (0xff000000 or rgb).toInt()

val PALETTES = listOf(
    Palette("escuro", "Trilha escura", R.style.Trilha, c(0x12201d), c(0x1b2f2a), c(0x365249), c(0xeef3ea), c(0xaebfb4),
        c(0xffa366), c(0x2a1407), error = c(0xffa79d), danger = c(0x4a2621), onDanger = c(0xffcabf)),
    Palette("claro", "Trilha clara", R.style.TrilhaClara, c(0xe7eee2), c(0xfafcf7), c(0xb9c9ba), c(0x16302a), c(0x45605a),
        c(0xb04213), c(0xfff8f1), error = c(0xb0261d), danger = c(0xf8ddd5), onDanger = c(0x8a2411)),
    Palette("catppuccin", "Catppuccin", R.style.Catppuccin, c(0x1e1e2e), c(0x313244), c(0x45475a), c(0xcdd6f4), c(0xbac2de),
        c(0xcba6f7), c(0x11111b), error = c(0xf38ba8), danger = c(0x4a2b3a), onDanger = c(0xf5c2d0)),
    Palette("gruvbox", "Gruvbox", R.style.Gruvbox, c(0x282828), c(0x32302f), c(0x504945), c(0xebdbb2), c(0xbdae93),
        c(0xfe8019), c(0x1d2021), error = c(0xfb4934), danger = c(0x4a2320), onDanger = c(0xffd0c7)),
    Palette("gruber", "Gruber Darker", R.style.Gruber, c(0x181818), c(0x181818), c(0x52494e), c(0xe4e4ef), c(0x95a99f),
        c(0xffdd33), c(0x000000), heading = c(0xffdd33), eyebrow = c(0xcc8c3c), live = c(0xff4f58),
        error = c(0xff4f58), danger = c(0xc73c3f), onDanger = c(0xffffff), round = 0, mono = true),
)

/** `id` salvo, ou a Trilha clara/escura conforme o sistema. */
fun paletteFor(context: Context, id: String?): Palette {
    PALETTES.find { it.id == id }?.let { return it }
    val night = context.resources.configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK
    return PALETTES[if (night == Configuration.UI_MODE_NIGHT_NO) 1 else 0]
}

/** As fontes do desktop; o CI as converte para assets (android.yml). Sem elas, a do sistema. */
class Fonts(context: Context, palette: Palette) {
    private val assets = context.assets
    private fun load(file: String, fallback: Typeface, weight: Int? = null): Typeface = runCatching {
        Typeface.Builder(assets, "fonts/$file.ttf")
            .apply { if (weight != null) setFontVariationSettings("'wght' $weight") }
            .build()
    }.getOrNull() ?: fallback

    private val iosevka = "iosevka-latin-400-normal"
    val ui = if (palette.mono) load(iosevka, Typeface.MONOSPACE) else load("ibm-plex-sans-latin-400-normal", Typeface.SANS_SERIF)
    val strong = if (palette.mono) load("iosevka-latin-700-normal", Typeface.MONOSPACE)
        else load("ibm-plex-sans-latin-600-normal", Typeface.DEFAULT_BOLD)
    val display = if (palette.mono) strong
        else load("bricolage-grotesque-latin-wght-normal", Typeface.DEFAULT_BOLD, 700)
}
