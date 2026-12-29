package com.gwennocas.getscreenshare

import android.content.Context
import android.app.AlertDialog
import android.content.Intent
import android.content.res.ColorStateList
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.graphics.drawable.RippleDrawable
import android.view.Gravity
import android.media.projection.MediaProjectionManager
import android.os.Bundle
import android.text.InputType
import android.view.View
import android.view.ViewGroup.LayoutParams.MATCH_PARENT
import android.view.ViewGroup.LayoutParams.WRAP_CONTENT
import android.view.WindowManager
import android.widget.Button
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import androidx.activity.ComponentActivity
import androidx.activity.addCallback
import androidx.activity.result.contract.ActivityResultContracts.StartActivityForResult
import androidx.core.view.WindowCompat
import androidx.lifecycle.lifecycleScope
import io.livekit.android.AudioOptions
import io.livekit.android.AudioType
import io.livekit.android.LiveKit
import io.livekit.android.LiveKitOverrides
import io.livekit.android.RoomOptions
import io.livekit.android.audio.NoAudioHandler
import io.livekit.android.events.RoomEvent
import io.livekit.android.events.collect
import io.livekit.android.renderer.TextureViewRenderer
import io.livekit.android.room.Room
import io.livekit.android.room.participant.VideoTrackPublishDefaults
import io.livekit.android.room.track.VideoCodec
import io.livekit.android.room.track.VideoEncoding
import io.livekit.android.room.track.VideoTrack
import io.livekit.android.room.track.screencapture.ScreenCaptureParams
import java.net.HttpURLConnection
import java.net.URL
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.json.JSONObject

class MainActivity : ComponentActivity() {
    private class Tile(val view: View, val renderer: TextureViewRenderer, val track: VideoTrack)

    private var room: Room? = null
    private var events: Job? = null
    private var sharing = false
    private val tiles = mutableMapOf<String, Tile>()

    private lateinit var palette: Palette
    private lateinit var fonts: Fonts
    private lateinit var liveBadge: TextView
    private lateinit var emptyState: TextView
    private lateinit var lobby: View
    private lateinit var roomView: View
    private lateinit var nameField: EditText
    private lateinit var serverField: EditText
    private lateinit var codeField: EditText
    private lateinit var roomField: EditText
    private lateinit var joinButton: Button
    private lateinit var error: TextView
    private lateinit var status: TextView
    private lateinit var shareButton: Button
    private lateinit var tileList: LinearLayout

    private val projection = registerForActivityResult(StartActivityForResult()) { result ->
        val data = result.data
        if (result.resultCode == RESULT_OK && data != null) share(data)
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        val prefs = getPreferences(Context.MODE_PRIVATE)
        palette = paletteFor(this, prefs.getString("theme", null))
        setTheme(palette.style)
        super.onCreate(savedInstanceState)
        fonts = Fonts(this, palette)
        WindowCompat.getInsetsController(window, window.decorView).apply {
            isAppearanceLightStatusBars = palette.id == "claro"
            isAppearanceLightNavigationBars = palette.id == "claro"
        }

        nameField = field("Como te chamam?", prefs.getString("name", ""))
        serverField = field("Cole o convite aqui", prefs.getString("server", ""))
        codeField = field("Vem junto no convite", prefs.getString("code", ""))
        codeField.inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_PASSWORD
        codeField.typeface = fonts.ui
        roomField = field("Nome da sala", prefs.getString("room", ""))
        joinButton = button("Entrar na sala", palette.accent, palette.onAccent) { join() }
        error = label("", 14f, palette.error)
        lobby = ScrollView(this).apply {
            isFillViewport = true
            addView(column(
                label("Distância é só um detalhe", 14f, palette.eyebrow, fonts.strong),
                label("Sua tela.\nTodo mundo junto.", 34f, palette.heading, fonts.display),
                label("Um jogo, um filme ou só uma ideia.", 16f, palette.muted).spaced(20),
                caption("Seu nome"), nameField.named("Seu nome"),
                caption("Servidor ou convite"), serverField.named("Servidor ou convite"),
                caption("Código de acesso"), codeField.named("Código de acesso"),
                caption("Sala"), roomField.named("Sala"),
                error,
                joinButton.spaced(8),
                button("Aparência: ${palette.label}", null, palette.muted) { pickTheme() },
            ))
        }

        status = label("", 22f, palette.heading, fonts.display)
        liveBadge = label("● ao vivo", 14f, palette.live, fonts.strong).apply { visibility = View.GONE }
        shareButton = button("Transmitir tela", palette.accent, palette.onAccent) { toggleShare() }
        emptyState = label("Ninguém transmitindo ainda.\nA tela dos outros aparece aqui.", 15f, palette.muted).apply {
            gravity = Gravity.CENTER
            setPadding(0, dp(48), 0, dp(48))
        }
        tileList = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
        roomView = column(status, liveBadge).apply {
            addView(
                ScrollView(context).apply { addView(column(emptyState, tileList).apply { setPadding(0, 0, 0, 0) }) },
                LinearLayout.LayoutParams(MATCH_PARENT, 0, 1f),
            )
            addView(shareButton, rowParams(8))
            addView(button("Sair da sala", null, palette.text) { leave() }, rowParams(8))
            visibility = View.GONE
        }

        setContentView(LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            fitsSystemWindows = true
            addView(lobby, MATCH_PARENT, MATCH_PARENT)
            addView(roomView, MATCH_PARENT, MATCH_PARENT)
        })
        // "Voltar" na sala só esconde o app: a transmissão continua.
        onBackPressedDispatcher.addCallback(this) {
            if (room != null) moveTaskToBack(true) else finish()
        }
    }

    override fun onDestroy() {
        // shortcut: a sala vive na Activity; se o Android a destruir em segundo plano,
        // a transmissão acaba. Mover para um serviço próprio se isso acontecer na prática.
        close()
        super.onDestroy()
    }

    private fun join() {
        readInvite(serverField.text.toString())?.let {
            serverField.setText(it.serverUrl)
            codeField.setText(it.accessCode)
            if (it.room.isNotEmpty()) roomField.setText(it.room)
        }
        val name = nameField.text.toString().trim().take(40)
        val server = serverField.text.toString().trim().trimEnd('/')
        val code = codeField.text.toString()
        val roomName = roomField.text.toString().trim()
        error.text = when {
            name.isEmpty() -> "Digite seu nome."
            !server.startsWith("http://") && !server.startsWith("https://") ->
                "O endereço do servidor começa com http:// ou https://."
            code.isEmpty() -> "Digite o código de acesso."
            !ROOM_RE.matches(roomName) -> "A sala pode ter letras, números, espaço, - e _."
            else -> ""
        }
        if (error.text.isNotEmpty()) return
        getPreferences(Context.MODE_PRIVATE).edit()
            .putString("name", name).putString("server", server)
            .putString("code", code).putString("room", roomName).apply()

        joinButton.isEnabled = false
        joinButton.text = "Conectando…"
        lifecycleScope.launch {
            try {
                val (url, token) = withContext(Dispatchers.IO) { requestToken(server, code, name, roomName) }
                val next = createRoom()
                room = next
                events = launch { next.events.collect(::onEvent) }
                next.connect(url, token)
                lobby.visibility = View.GONE
                roomView.visibility = View.VISIBLE
                status.text = roomName
                window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
            } catch (e: Exception) {
                close()
                error.text = e.message ?: "Não foi possível entrar na sala."
            } finally {
                joinButton.isEnabled = true
                joinButton.text = "Entrar na sala"
            }
        }
    }

    private fun createRoom() = LiveKit.create(
        applicationContext,
        RoomOptions(
            screenShareTrackPublishDefaults = VideoTrackPublishDefaults(
                videoEncoding = VideoEncoding(maxBitrate = 10_000_000, maxFps = 30),
                simulcast = false, // o WebRTC baixa sozinho se a rede não aguentar
                videoCodec = VideoCodec.H264.codecName, // codificado na placa de vídeo
            ),
        ),
        // Áudio como mídia comum, sem pedir foco nem mudar o modo do aparelho:
        // entrar numa sala não pode mexer numa ligação em andamento.
        LiveKitOverrides(
            audioOptions = AudioOptions(
                audioOutputType = AudioType.MediaAudioType(),
                audioHandler = NoAudioHandler(),
                disableAudioPrewarming = true,
            ),
        ),
    )

    private fun requestToken(server: String, code: String, name: String, roomName: String): Pair<String, String> {
        val http = URL("$server/token").openConnection() as HttpURLConnection
        try {
            http.connectTimeout = 15_000
            http.readTimeout = 60_000 // o Render suspenso demora a acordar
            http.requestMethod = "POST"
            http.doOutput = true
            http.setRequestProperty("content-type", "application/json")
            val body = JSONObject()
                .put("room", roomName).put("identity", identityFor(name))
                .put("name", name).put("accessCode", code)
            http.outputStream.use { it.write(body.toString().toByteArray()) }
            val ok = http.responseCode == 200
            val text = (if (ok) http.inputStream else http.errorStream)?.bufferedReader()?.use { it.readText() }
            val reply = runCatching { JSONObject(text.orEmpty()) }.getOrNull()
            check(ok && reply != null) {
                reply?.optString("error")?.ifEmpty { null } ?: "O servidor respondeu com erro ${http.responseCode}."
            }
            return reply.getString("url") to reply.getString("token")
        } finally {
            http.disconnect()
        }
    }

    private fun onEvent(event: RoomEvent) {
        when (event) {
            is RoomEvent.TrackSubscribed -> (event.track as? VideoTrack)?.let {
                addTile(event.publication.sid, event.participant.name ?: "Participante", it)
            }
            is RoomEvent.TrackUnsubscribed -> removeTile(event.publications.sid)
            is RoomEvent.Reconnecting -> status.text = "Reconectando…"
            is RoomEvent.Reconnected -> status.text = "Conectado"
            is RoomEvent.Disconnected -> {
                close()
                error.text = "A conexão com a sala foi encerrada."
            }
            else -> {}
        }
    }

    private fun addTile(id: String, person: String, track: VideoTrack) {
        val current = room ?: return
        removeTile(id)
        val renderer = TextureViewRenderer(this)
        current.initVideoRenderer(renderer)
        track.addRenderer(renderer)
        val tile = column(label(person, 14f, palette.text, fonts.strong)).apply {
            background = box(palette.surface, palette.line)
        }
        tile.addView(renderer, MATCH_PARENT, (resources.displayMetrics.widthPixels * 9 / 16))
        tileList.addView(tile, rowParams(12))
        emptyState.visibility = View.GONE
        tiles[id] = Tile(tile, renderer, track)
    }

    private fun removeTile(id: String) {
        val tile = tiles.remove(id) ?: return
        tile.track.removeRenderer(tile.renderer)
        tile.renderer.release()
        tileList.removeView(tile.view)
        if (tiles.isEmpty()) emptyState.visibility = View.VISIBLE
    }

    private fun toggleShare() {
        if (sharing) return stopShare()
        val manager = getSystemService(MediaProjectionManager::class.java)
        projection.launch(manager.createScreenCaptureIntent())
    }

    private fun share(permission: Intent) {
        val current = room ?: return
        lifecycleScope.launch {
            try {
                // onStop: a pessoa parou pelo aviso do próprio Android.
                val params = ScreenCaptureParams(permission, onStop = { runOnUiThread { stopShare() } })
                check(current.localParticipant.setScreenShareEnabled(true, params)) { "recusado" }
                showSharing(true)
            } catch (e: Exception) {
                status.text = "Não foi possível transmitir: ${e.message}"
            }
        }
    }

    private fun stopShare() {
        val current = room ?: return
        showSharing(false)
        lifecycleScope.launch { current.localParticipant.setScreenShareEnabled(false) }
    }

    private fun leave() {
        error.text = ""
        close()
    }

    private fun close() {
        val current = room ?: return
        room = null
        events?.cancel()
        tiles.keys.toList().forEach(::removeTile)
        current.disconnect()
        current.release()
        showSharing(false)
        window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        roomView.visibility = View.GONE
        lobby.visibility = View.VISIBLE
    }

    private fun showSharing(on: Boolean) {
        sharing = on
        liveBadge.visibility = if (on) View.VISIBLE else View.GONE
        shareButton.text = if (on) "Parar transmissão" else "Transmitir tela"
        paint(shareButton, if (on) palette.danger else palette.accent, if (on) palette.onDanger else palette.onAccent)
    }

    // Só na entrada: recriar a tela dentro da sala derrubaria a transmissão.
    private fun pickTheme() {
        val ids = listOf("sistema") + PALETTES.map { it.id }
        val labels = listOf("Seguir o sistema") + PALETTES.map { it.label }
        val prefs = getPreferences(Context.MODE_PRIVATE)
        AlertDialog.Builder(this)
            .setTitle("Aparência")
            .setSingleChoiceItems(labels.toTypedArray(), ids.indexOf(prefs.getString("theme", "sistema"))) { dialog, i ->
                prefs.edit()
                    .putString("theme", ids[i])
                    .putString("name", nameField.text.toString()).putString("server", serverField.text.toString())
                    .putString("code", codeField.text.toString()).putString("room", roomField.text.toString())
                    .apply()
                dialog.dismiss()
                recreate()
            }
            .show()
    }

    private fun dp(value: Int) = (value * resources.displayMetrics.density).toInt()

    private fun rowParams(top: Int) =
        LinearLayout.LayoutParams(MATCH_PARENT, WRAP_CONTENT).apply { topMargin = dp(top) }

    private fun <T : View> T.spaced(bottom: Int) = apply {
        layoutParams = LinearLayout.LayoutParams(MATCH_PARENT, WRAP_CONTENT).apply { bottomMargin = dp(bottom) }
    }

    private fun box(fill: Int, line: Int) = GradientDrawable().apply {
        setColor(fill)
        setStroke(dp(1), line)
        cornerRadius = dp(palette.round).toFloat()
    }

    private fun column(vararg views: View) = LinearLayout(this).apply {
        orientation = LinearLayout.VERTICAL
        setPadding(dp(16), dp(16), dp(16), dp(16))
        views.forEach { addView(it, it.layoutParams ?: LinearLayout.LayoutParams(MATCH_PARENT, WRAP_CONTENT)) }
    }

    private fun label(value: String, size: Float, color: Int, font: Typeface = fonts.ui) = TextView(this).apply {
        text = value
        textSize = size
        typeface = font
        setTextColor(color)
    }

    private fun caption(value: String) = label(value, 13f, palette.muted).apply { setPadding(0, dp(12), 0, dp(6)) }

    private fun EditText.named(name: String) = apply { id = View.generateViewId(); contentDescription = name }

    private fun field(label: String, value: String?) = EditText(this).apply {
        hint = label
        inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS
        setText(value)
        textSize = 16f
        typeface = fonts.ui
        setTextColor(palette.text)
        setHintTextColor(palette.muted)
        background = box(palette.surface, palette.line)
        minHeight = dp(48)
        setPadding(dp(14), dp(10), dp(14), dp(10))
    }

    private fun button(label: String, fill: Int?, color: Int, action: () -> Unit) = Button(this).apply {
        text = label
        isAllCaps = false
        textSize = 16f
        typeface = fonts.strong
        stateListAnimator = null
        minHeight = dp(48)
        paint(this, fill, color)
        setOnClickListener { action() }
    }

    /** Sem `fill`, o botão é só o contorno. */
    private fun paint(button: Button, fill: Int?, color: Int) {
        button.setTextColor(color)
        button.background = RippleDrawable(
            ColorStateList.valueOf(color and 0x33ffffff),
            box(fill ?: 0, fill ?: palette.line),
            null,
        )
    }
}
