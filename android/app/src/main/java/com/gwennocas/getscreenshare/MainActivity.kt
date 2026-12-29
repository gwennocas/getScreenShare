package com.gwennocas.getscreenshare

import android.content.Context
import android.content.Intent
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
        super.onCreate(savedInstanceState)
        val prefs = getPreferences(Context.MODE_PRIVATE)

        nameField = field("Seu nome", prefs.getString("name", ""))
        serverField = field("Endereço do servidor ou convite", prefs.getString("server", ""))
        codeField = field("Código de acesso", prefs.getString("code", ""))
        codeField.inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_PASSWORD
        roomField = field("Sala", prefs.getString("room", ""))
        joinButton = button("Entrar") { join() }
        error = TextView(this).apply { setTextColor(0xffffa79d.toInt()) }
        lobby = ScrollView(this).apply {
            addView(column(nameField, serverField, codeField, roomField, joinButton, error))
        }

        status = TextView(this)
        shareButton = button("Transmitir tela") { toggleShare() }
        tileList = column()
        roomView = column(status, shareButton, button("Sair") { leave() }).apply {
            addView(ScrollView(context).apply { addView(tileList) }, LinearLayout.LayoutParams(MATCH_PARENT, 0, 1f))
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
                status.text = "Sala $roomName"
                window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
            } catch (e: Exception) {
                close()
                error.text = e.message ?: "Não foi possível entrar na sala."
            } finally {
                joinButton.isEnabled = true
                joinButton.text = "Entrar"
            }
        }
    }

    private fun createRoom() = LiveKit.create(
        applicationContext,
        RoomOptions(
            screenShareTrackPublishDefaults = VideoTrackPublishDefaults(
                videoEncoding = VideoEncoding(maxBitrate = 4_000_000, maxFps = 30),
                simulcast = false,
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
        val tile = column(TextView(this).apply { text = person })
        tile.addView(renderer, MATCH_PARENT, (resources.displayMetrics.widthPixels * 9 / 16))
        tileList.addView(tile)
        tiles[id] = Tile(tile, renderer, track)
    }

    private fun removeTile(id: String) {
        val tile = tiles.remove(id) ?: return
        tile.track.removeRenderer(tile.renderer)
        tile.renderer.release()
        tileList.removeView(tile.view)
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
                sharing = true
                shareButton.text = "Parar transmissão"
            } catch (e: Exception) {
                status.text = "Não foi possível transmitir: ${e.message}"
            }
        }
    }

    private fun stopShare() {
        val current = room ?: return
        sharing = false
        shareButton.text = "Transmitir tela"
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
        sharing = false
        shareButton.text = "Transmitir tela"
        window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        roomView.visibility = View.GONE
        lobby.visibility = View.VISIBLE
    }

    private fun column(vararg views: View) = LinearLayout(this).apply {
        orientation = LinearLayout.VERTICAL
        val pad = (12 * resources.displayMetrics.density).toInt()
        setPadding(pad, pad, pad, pad)
        views.forEach { addView(it, MATCH_PARENT, WRAP_CONTENT) }
    }

    private fun field(label: String, value: String?) = EditText(this).apply {
        hint = label
        contentDescription = label
        inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS
        setText(value)
    }

    private fun button(label: String, action: () -> Unit) = Button(this).apply {
        text = label
        isAllCaps = false
        setOnClickListener { action() }
    }
}
