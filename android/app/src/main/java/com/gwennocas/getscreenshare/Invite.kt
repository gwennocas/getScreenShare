package com.gwennocas.getscreenshare

import java.net.URI
import java.net.URLDecoder

data class Invite(val serverUrl: String, val accessCode: String, val room: String)

/** O mesmo convite que o app de desktop gera: `http://ip:porta/#sala=…&codigo=…`. */
fun readInvite(text: String): Invite? {
    val url = runCatching { URI(text.trim()) }.getOrNull() ?: return null
    if (url.scheme !in listOf("http", "https") || url.rawAuthority == null) return null
    val fields = url.rawFragment.orEmpty().split('&').mapNotNull { pair ->
        val (key, value) = pair.split('=', limit = 2).takeIf { it.size == 2 } ?: return@mapNotNull null
        runCatching { key to URLDecoder.decode(value, "UTF-8") }.getOrNull()
    }.toMap()
    val code = fields["codigo"]?.takeIf { it.isNotEmpty() } ?: return null
    val server = "${url.scheme}://${url.rawAuthority}${url.rawPath.orEmpty().trimEnd('/')}"
    return Invite(server, code, fields["sala"].orEmpty())
}

/** A mesma regra do servidor de tokens (server/app.js). */
val ROOM_RE = Regex("""[\p{L}\p{N}_\- ]{1,64}""")

fun identityFor(name: String): String {
    val prefix = name.filter { it.isLetterOrDigit() || it == '_' || it == '-' }.take(24).ifEmpty { "android" }
    return "$prefix-${(100_000..999_999).random()}"
}
