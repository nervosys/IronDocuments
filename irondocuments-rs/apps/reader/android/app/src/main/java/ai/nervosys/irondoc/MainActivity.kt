// SPDX-License-Identifier: AGPL-3.0-or-later
package ai.nervosys.irondoc

import android.util.AtomicFile
import java.io.File
import android.app.AlertDialog
import android.app.Activity
import android.content.Intent
import android.net.Uri
import android.os.Bundle
import android.view.Gravity
import android.view.ViewGroup.LayoutParams.MATCH_PARENT
import android.view.ViewGroup.LayoutParams.WRAP_CONTENT
import android.widget.Button
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.TextView
import android.widget.Toast
import org.json.JSONObject
import java.util.concurrent.ExecutorService
import java.util.concurrent.Executors

/**
 * The Android shell.
 *
 * Built in code rather than XML layouts to keep the whole platform surface
 * readable in one file: this is the *only* Android-specific logic, and it is
 * deliberately thin. Every button calls `Reader.execute` with the same action
 * names the desktop app, the web shell and any agent use.
 */
class MainActivity : Activity() {

    private lateinit var page: PageView
    private lateinit var status: TextView
    private lateinit var query: EditText

    private val openDocument = 1001

    /**
     * The page on screen, 1-based. The runtime has no read-only "current page"
     * query, and asking `goto_page` for page 1 to learn it *moves* there, which
     * pinned every turn to page 2 or 1. So the page is tracked here and resynced
     * from what `goto_page` answers, since it clamps to the document.
     */
    private var currentPage = 1

    /**
     * Reads and parses a picked file off the UI thread: a 17 MB PDF held the
     * main thread for up to 1.7 s, and a larger file would pass the 5 s ANR
     * threshold.
     */
    private val openExecutor: ExecutorService = Executors.newSingleThreadExecutor { runnable ->
        Thread(runnable, "irondoc-open").apply { isDaemon = true }
    }

    /**
     * True while a file is being opened. Every `Reader` call takes one native
     * session lock, which the open holds for its whole parse, so any `Reader`
     * call on the UI thread meanwhile would wait for it: the very stall moving
     * the open was meant to remove. Each UI-thread entry point checks
     * [stillOpening] and steps aside instead. Read and written on the UI thread only.
     */
    private var opening = false

    private fun stillOpening(): Boolean {
        if (opening) status.text = "Still opening the document…"
        return opening
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)

        val root = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setBackgroundResource(R.color.reader_window)
        }

        // Android 15 draws targetSdk-35 apps edge to edge, so the content
        // starts at screen y=0 and the status bar sits on top of whatever is
        // first — here, the entire button row, which simply vanished. Insets
        // have to be consumed explicitly. Read from the decor view because this
        // runs before the first layout pass, when the root has none yet.
        root.setOnApplyWindowInsetsListener { view, insets ->
            val bars = insets.getInsets(
                android.view.WindowInsets.Type.systemBars()
                    or android.view.WindowInsets.Type.displayCutout()
            )
            view.setPadding(bars.left, bars.top, bars.right, bars.bottom)
            insets
        }

        // Two rows, not one. Six controls plus a search field do not fit across
        // a phone in portrait — on a 1080px screen the last two were pushed off
        // the edge entirely, which running it on a device is the only way to
        // notice. Each row weights its children so nothing depends on the
        // display width.
        val controls = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setBackgroundResource(R.color.reader_surface)
        }
        val even = { LinearLayout.LayoutParams(0, WRAP_CONTENT, 1f) }
        controls.addView(button("Open") { pickDocument() }, even())
        controls.addView(button("‹", "Previous page") { turn(-1) }, even())
        controls.addView(button("›", "Next page") { turn(1) }, even())
        controls.addView(button("−", "Zoom out") { page.zoom /= 1.25f }, even())
        controls.addView(button("+", "Zoom in") { page.zoom *= 1.25f }, even())

        val searchRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setBackgroundResource(R.color.reader_surface)
        }
        query = EditText(this).apply {
            hint = "Search…"
            setOnEditorActionListener { _, _, _ -> search(); true }
        }
        searchRow.addView(query, LinearLayout.LayoutParams(0, WRAP_CONTENT, 1f))
        searchRow.addView(button("Save") { save() })
        searchRow.addView(button("Recover") { recover() })

        page = PageView(this).apply {
            setBackgroundResource(R.color.reader_canvas)
            contentDescription = "Document page"
            onSwipePage = { delta -> turn(delta) }
            onNoGeometry = { status.text = "This format carries no page geometry." }
        }
        status = TextView(this).apply { text = "Open a document to begin." }

        root.addView(controls, LinearLayout.LayoutParams(MATCH_PARENT, WRAP_CONTENT))
        root.addView(searchRow, LinearLayout.LayoutParams(MATCH_PARENT, WRAP_CONTENT))
        root.addView(page, LinearLayout.LayoutParams(MATCH_PARENT, 0, 1f))
        root.addView(status, LinearLayout.LayoutParams(MATCH_PARENT, WRAP_CONTENT))
        setContentView(root)
        val replica = Reader.configureReplica(noBackupFilesDir.absolutePath)
        if (replica.has("error")) status.text = "Editing unavailable: ${replica.optString("error")}"
        val recovery = Reader.configureRecovery(File(filesDir, "recovery").absolutePath)
        if (recovery.has("error")) status.text = "Recovery unavailable: ${recovery.optString("error")}" else {
            val count = recovery.optJSONArray("recoveries")?.length() ?: 0
            if (count > 0) status.text = "$count recovery checkpoint(s) available. Tap Recover."
        }
        // The manifest offers to open PDFs and text shared from other apps, so
        // the file such a launch carries has to be read; this once ignored it
        // and opened to an empty reader. Only on a fresh start: a recreated
        // activity (rotation) still holds its launch intent, and the session
        // already has that document open.
        if (savedInstanceState == null) openViewIntent(intent)
    }

    override fun onNewIntent(intent: Intent) {
        super.onNewIntent(intent)
        setIntent(intent)
        openViewIntent(intent)
    }

    private fun openViewIntent(intent: Intent?) {
        if (intent?.action != Intent.ACTION_VIEW) return
        val uri = intent.data ?: return
        if (stillOpening()) return
        if (Reader.isDirty()) { status.text = "Save current changes before opening another document."; return }
        openUri(uri)
    }

    private fun button(label: String, description: String? = null, onClick: () -> Unit) =
        Button(this).apply {
            text = label
            contentDescription = description
            setOnClickListener {
                if (stillOpening()) return@setOnClickListener
                onClick(); showRecoveryError(); page.invalidateContent()
            }
        }

    /**
     * The Storage Access Framework, not a file path: scoped storage means the
     * app never sees a path it could hand to Rust, which is exactly why the
     * core opens from bytes.
     */
    private fun pickDocument() {
        if (Reader.isDirty()) { status.text = "Save current changes before opening another document."; return }
        startActivityForResult(
            Intent(Intent.ACTION_OPEN_DOCUMENT).apply {
                addCategory(Intent.CATEGORY_OPENABLE)
                type = "*/*"
            },
            openDocument,
        )
    }

    override fun onActivityResult(request: Int, result: Int, data: Intent?) {
        super.onActivityResult(request, result, data)
        if (request != openDocument || result != RESULT_OK) return
        val uri: Uri = data?.data ?: return
        openUri(uri)
    }

    private fun openUri(uri: Uri) {
        opening = true
        status.text = "Opening…"
        openExecutor.execute {
            val info: JSONObject = try {
                val bytes = contentResolver.openInputStream(uri)?.use { it.readBytes() }
                if (bytes == null) JSONObject().put("ok", false).put("error", "the file could not be read")
                else Reader.open(bytes)
            } catch (error: Exception) {
                JSONObject().put("ok", false).put("error", error.message ?: error.toString())
            }
            runOnUiThread {
                if (isDestroyed) return@runOnUiThread
                opening = false
                currentPage = 1
                status.text = if (info.optBoolean("ok"))
                    "${info.optString("title")} — ${info.optString("format")}, ${info.optInt("pages")} page(s)"
                else
                    "Could not open: ${info.optString("error")}"
                page.invalidateContent()
            }
        }
    }

    private fun turn(delta: Int) {
        if (stillOpening()) return
        val target = (currentPage + delta).coerceAtLeast(1)
        currentPage = Reader.execute("goto_page", JSONObject().put("page", target))
            .optInt("page", currentPage)
        page.invalidateContent()
    }

    private fun search() {
        if (stillOpening()) return
        val text = query.text.toString().trim()
        if (text.isEmpty()) return
        val hits = Reader.execute("search", JSONObject().put("query", text))
            .optJSONArray("hits")
        status.text = "${hits?.length() ?: 0} result(s)"
    }

    private fun save() {
        var delivery: Reader.SaveDelivery? = null
        try {
            val prepared = Reader.prepareSave()
            delivery = prepared
            val output = AtomicFile(File(filesDir, "document.adf"))
            val stream = output.startWrite()
            try {
                stream.write(prepared.bytes)
                stream.flush()
                stream.fd.sync()
                output.finishWrite(stream)
            } catch (error: Exception) {
                output.failWrite(stream)
                throw error
            }
            check(output.openRead().use { it.readBytes() }.contentEquals(prepared.bytes)) {
                "Saved file did not match the prepared document"
            }
            val acknowledgement = Reader.execute("acknowledge_save", JSONObject().put("token", prepared.token))
            status.text = if (acknowledgement.has("error"))
                "Saved local copy; newer edits remain unsaved: ${acknowledgement.optString("error")}" else
                "Saved ${prepared.bytes.size} bytes to app storage."
        } catch (error: Exception) {
            delivery?.let { Reader.execute("cancel_save", JSONObject().put("token", it.token)) }
            status.text = "Could not save: ${error.message}"
        }
    }

    private fun showRecoveryError() {
        if (opening) return
        val recovery = Reader.execute("recovery_status")
        if (recovery.has("error")) status.text = "${status.text} — Recovery unavailable: ${recovery.optString("error")}"
    }

    private fun recover() {
        val result = Reader.execute("list_recoveries")
        if (result.has("error")) { status.text = result.optString("error"); return }
        val records = result.optJSONArray("recoveries")
        if (records == null || records.length() == 0) { status.text = "No recovery checkpoints available."; return }
        val labels = Array(records.length()) { index ->
            val record = records.getJSONObject(index)
            "${record.optString("title", "Untitled")} — ${java.util.Date(record.optLong("updated"))} (${record.optString("id").take(8)})"
        }
        AlertDialog.Builder(this).setTitle("Recovery checkpoints").setItems(labels) { _, index ->
            val id = records.getJSONObject(index).getString("id")
            AlertDialog.Builder(this).setTitle(labels[index])
                .setPositiveButton("Restore") { _, _ ->
                    val restored = Reader.execute("restore_checkpoint", JSONObject().put("id", id))
                    status.text = if (restored.has("error")) restored.optString("error") else "Restored as unsaved work."
                    showRecoveryError()
                    page.invalidateContent()
                }
                .setNeutralButton("Discard checkpoint") { _, _ ->
                    val discarded = Reader.execute("discard_checkpoint", JSONObject().put("id", id))
                    status.text = if (discarded.has("error")) discarded.optString("error") else "Checkpoint discarded; open contents unchanged."
                }
                .setNegativeButton("Cancel", null).show()
        }.setNegativeButton("Cancel", null).show()
    }

    override fun onStop() {
        // Mid-open there is nothing unsaved to checkpoint: opening is refused
        // while the current document is dirty, and the new one is pristine.
        if (!opening) Reader.execute("checkpoint_recovery")
        super.onStop()
    }

    override fun onDestroy() {
        openExecutor.shutdown()
        super.onDestroy()
    }

    override fun onResume() {
        super.onResume()
        showRecoveryError()
    }

    // Deprecated in favour of OnBackPressedDispatcher, which lives in AndroidX.
    // This app deliberately has no AndroidX dependency — the shell is meant to
    // stay thin — so the platform method is the right one here.
    @Deprecated("Superseded by OnBackPressedDispatcher in AndroidX")
    override fun onBackPressed() {
        if (!opening && Reader.isDirty()) {
            Toast.makeText(this, "Unsaved edits — press again to discard.", Toast.LENGTH_SHORT).show()
            if (!discardArmed) { discardArmed = true; return }
        }
        @Suppress("DEPRECATION")
        super.onBackPressed()
    }

    private var discardArmed = false
}
