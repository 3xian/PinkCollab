package dev.pinkcollab.ui

import android.text.TextUtils
import android.util.Base64
import android.webkit.WebResourceRequest
import android.webkit.WebResourceResponse
import android.webkit.WebView
import android.webkit.WebViewClient
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.key
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import java.io.ByteArrayInputStream

private val imageDataUri = Regex("^data:image/(?:png|jpeg|gif|webp|avif|bmp|svg\\+xml)[;,]", RegexOption.IGNORE_CASE)

@Composable
internal fun FormImage(image: FormBlock.Image) {
    if (!image.inlineSvg && !imageDataUri.containsMatchIn(image.source)) {
        Text(if (image.alt.isNotBlank()) "Image not loaded: ${image.alt}" else "Image not loaded")
        return
    }
    key(image) {
        AndroidView(
            modifier = Modifier.fillMaxWidth().height(184.dp).semantics { contentDescription = image.alt.ifBlank { "Form image" } },
            factory = { context ->
                WebView(context).apply {
                    settings.javaScriptEnabled = false
                    settings.blockNetworkLoads = true
                    settings.allowFileAccess = false
                    settings.allowContentAccess = false
                    settings.domStorageEnabled = false
                    isVerticalScrollBarEnabled = false
                    isHorizontalScrollBarEnabled = false
                    isFocusable = false
                    setOnLongClickListener { true }
                    setBackgroundColor(android.graphics.Color.TRANSPARENT)
                    webViewClient = object : WebViewClient() {
                        override fun shouldOverrideUrlLoading(view: WebView, request: WebResourceRequest) = true
                        override fun shouldInterceptRequest(view: WebView, request: WebResourceRequest): WebResourceResponse? =
                            if (request.url.scheme == "data") null else WebResourceResponse("text/plain", "UTF-8", ByteArrayInputStream(byteArrayOf()))
                    }
                    val src = if (image.inlineSvg) "data:image/svg+xml;base64," +
                        Base64.encodeToString(image.source.toByteArray(Charsets.UTF_8), Base64.NO_WRAP) else image.source
                    val page = """<!doctype html><meta http-equiv="Content-Security-Policy" content="default-src 'none'; img-src data:; style-src 'unsafe-inline'; form-action 'none'; base-uri 'none'"><meta name="viewport" content="width=device-width,initial-scale=1"><style>html,body,img{margin:0;width:100%;height:100%;overflow:hidden;object-fit:contain}</style><img src="${TextUtils.htmlEncode(src)}">"""
                    loadDataWithBaseURL(null, page, "text/html", "UTF-8", null)
                }
            },
            onReset = null,
            onRelease = { it.destroy() },
        )
    }
}
