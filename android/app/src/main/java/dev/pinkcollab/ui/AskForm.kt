package dev.pinkcollab.ui

import org.jsoup.Jsoup
import org.jsoup.nodes.Element
import org.jsoup.nodes.Node
import org.jsoup.nodes.TextNode
import org.jsoup.select.NodeFilter
import org.jsoup.select.NodeFilter.FilterResult

internal sealed interface FormBlock {
    data class Text(val value: String, val heading: Boolean = false, val preformatted: Boolean = false) : FormBlock
    data class Image(val source: String, val alt: String, val inlineSvg: Boolean) : FormBlock
    data class Control(val field: Int, val option: Int? = null) : FormBlock
}

internal sealed interface FormField {
    val name: String
    val label: String
    val required: Boolean

    data class Input(override val name: String, override val label: String, override val required: Boolean,
        val type: String, val value: String, val placeholder: String, val disabled: Boolean, val readOnly: Boolean,
        val constraintHint: String?) : FormField {
        val numeric get() = type == "number" || type == "range"
    }

    class Choice(override val name: String, override val label: String, override var required: Boolean,
        val multiple: Boolean, val select: Boolean) : FormField {
        val options = mutableListOf<FormOption>()
        val arrayValue get() = multiple && options.size > 1
        var other = false
    }
}

internal data class FormOption(val value: String, val label: String, val checked: Boolean, val disabled: Boolean)
internal data class AskForm(val blocks: List<FormBlock>, val fields: List<FormField>, val hidden: Map<String, String>)

private const val controls = "input,textarea,select"
private val whitespace = Regex("\\s+")
private const val jsSpace = "[\\t-\\r \\u00A0\\u1680\\u2000-\\u200A\\u2028\\u2029\\u202F\\u205F\\u3000\\uFEFF]"
private val jsWhitespace = Regex("$jsSpace+")
private val otherLabel = Regex("^$jsSpace*[oO][tT][hH][eE][rR](?![A-Za-z0-9_])")
private val headings = setOf("h1", "h2", "h3", "h4", "h5", "h6", "legend", "summary")
private val textInputTypes = setOf("text", "search", "url", "tel", "email", "password")

private fun Element.constraintHint(type: String): String? {
    val hints = buildList {
        fun bound(key: String, label: String) {
            val value = attr(key).trim()
            if (value.toDoubleOrNull()?.isFinite() == true) add("$label: $value")
        }
        fun length(key: String, label: String) {
            val value = attr(key).trim().toIntOrNull()
            if (value != null && value >= 0) add("$label: $value")
        }
        if (type == "number" || type == "range") {
            bound("min", "Minimum")
            bound("max", "Maximum")
        }
        if (type in textInputTypes || type == "textarea") {
            length("minlength", "Minimum length")
            length("maxlength", "Maximum length")
        }
        if (type in textInputTypes) attr("pattern").takeIf { it.isNotBlank() }?.let { add("Pattern: $it") }
    }
    return if (hints.isEmpty()) null else hints.joinToString(" · ")
}

private fun Element.formCaption(): String = clone().apply {
    select("$controls,svg,style,title,head").remove()
    select("img").forEach { it.replaceWith(TextNode(it.attr("alt"))) }
}.text().replace(jsWhitespace, " ").trim(' ')

internal fun parseAskForm(html: String): AskForm {
    val document = Jsoup.parse(html)
    val root = document.selectFirst("form") ?: document.body()
    root.select("script,template,button,iframe,object,embed,noscript,link,meta").remove()
    val fields = mutableListOf<FormField>()
    val blocks = mutableListOf<FormBlock>()
    val hidden = mutableMapOf<String, String>()
    val groups = mutableMapOf<Pair<String, String>, Int>()
    val labels = mutableMapOf<Element, String>()
    val boundLabels = mutableSetOf<Element>()
    val byId = root.select(controls).asSequence().filter { it.id().isNotEmpty() }.associateBy { it.id() }
    for (label in root.select("label")) {
        val targets = label.select(controls).toMutableList()
        byId[label.attr("for")]?.let(targets::add)
        if (targets.isEmpty()) continue
        boundLabels.add(label)
        val caption = label.formCaption()
        if (caption.isNotBlank()) targets.forEach { labels.putIfAbsent(it, caption) }
    }

    fun addControl(el: Element, matrixLabel: String = "") {
        val name = el.attr("name")
        val label = matrixLabel.ifEmpty { labels[el] ?: el.attr("aria-label").ifBlank { el.attr("title") } }
        val required = el.hasAttr("required")
        val disabled = el.hasAttr("disabled") || el.closest("fieldset[disabled]") != null
        val type = if (el.normalName() == "input") el.attr("type").lowercase().ifBlank { "text" } else el.normalName()
        when (type) {
            "button", "file", "image", "reset", "submit" -> Unit
            "hidden" -> if (name.isNotEmpty() && !disabled) hidden[name] = el.attr("value")
            "radio", "checkbox" -> {
                val index = groups.getOrPut(type to name) {
                    fields.add(FormField.Choice(name, "", required, type == "checkbox", false))
                    fields.lastIndex
                }
                val field = fields[index] as FormField.Choice
                field.required = field.required || required
                val value = if (el.hasAttr("value")) el.attr("value") else "on"
                field.options.add(FormOption(value, label.ifBlank { el.attr("value").ifBlank { name } }, el.hasAttr("checked"), disabled))
                blocks.add(FormBlock.Control(index, field.options.lastIndex))
            }
            "select" -> {
                val field = FormField.Choice(name, label.ifBlank { name }, required, el.hasAttr("multiple"), true)
                val index = fields.size
                fields.add(field)
                if (field.label.isNotBlank()) blocks.add(FormBlock.Text(field.label))
                for (option in el.select("option")) {
                    val text = buildString {
                        option.forEachNode { if (it is TextNode) append(it.wholeText) }
                    }.replace(jsWhitespace, " ").trim(' ')
                    field.options.add(FormOption(if (option.hasAttr("value")) option.attr("value") else text, text,
                        option.hasAttr("selected"), disabled || option.hasAttr("disabled") || option.closest("optgroup[disabled]") != null))
                    blocks.add(FormBlock.Control(index, field.options.lastIndex))
                }
            }
            else -> {
                blocks.add(FormBlock.Control(fields.size))
                fields.add(FormField.Input(name, label.ifBlank { name }, required, type,
                    if (type == "textarea") el.wholeText() else el.attr("value"), el.attr("placeholder"), disabled,
                    el.hasAttr("readonly"), el.constraintHint(type)))
            }
        }
    }

    fun addMatrix(table: Element) {
        var header = emptyList<String>()
        for (row in table.select("tr")) {
            if (row.closest("table") !== table) continue
            val cells = row.children().filter { cell: Element -> cell.normalName() == "th" || cell.normalName() == "td" }
            if (cells.all { it.normalName() == "th" } && row.selectFirst(controls) == null) {
                header = cells.map { it.formCaption() }
                continue
            }
            val context = cells.asSequence().filter { it.selectFirst(controls) == null }
                .map { it.formCaption() }.filter { it.isNotEmpty() }.joinToString(" · ")
            if (context.isNotEmpty()) blocks.add(FormBlock.Text(context))
            for ((column, cell) in cells.withIndex()) {
                for (control in cell.select(controls)) {
                    val wrapping = control.closest("label")
                    val caption = if (wrapping != null && wrapping.closest("td,th") === cell) wrapping.formCaption() else cell.formCaption()
                    addControl(control, caption.ifEmpty { header.getOrNull(column).orEmpty() })
                }
            }
        }
    }

    val text = StringBuilder()
    var heading = false
    var labelDepth = 0
    fun flush() {
        val value = text.toString().trim().replace(whitespace, " ")
        if (value.isNotEmpty()) blocks.add(FormBlock.Text(value, heading))
        text.clear()
    }
    object : NodeFilter {
        override fun head(node: Node, depth: Int): FilterResult {
            if (node is TextNode && labelDepth == 0) text.append(node.wholeText)
            if (node !is Element) return FilterResult.CONTINUE
            val tag = node.normalName()
            if (node.isBlock || tag == "br" || tag == "input" || tag == "img" || tag == "svg" || tag == "select" || tag == "textarea") flush()
            when (tag) {
                "input", "select", "textarea" -> addControl(node)
                "table" -> if (node.selectFirst(controls) != null) addMatrix(node) else return FilterResult.CONTINUE
                "img" -> blocks.add(FormBlock.Image(node.attr("src").trim(), node.attr("alt"), false))
                "svg" -> {
                    val alt = node.attr("aria-label").ifBlank { node.selectFirst("title")?.text().orEmpty() }
                    node.attr("xmlns", "http://www.w3.org/2000/svg")
                    blocks.add(FormBlock.Image(node.outerHtml(), alt, true))
                }
                "pre" -> blocks.add(FormBlock.Text(node.wholeText(), preformatted = true))
                else -> {
                    if (tag in headings) heading = true
                    if (node in boundLabels) labelDepth++
                    if (tag == "li") text.append("• ")
                    return FilterResult.CONTINUE
                }
            }
            return FilterResult.SKIP_ENTIRELY
        }

        override fun tail(node: Node, depth: Int): FilterResult {
            if (node is Element) {
                if (node.isBlock) flush()
                if (node.normalName() in headings) heading = false
                if (node in boundLabels) labelDepth--
            }
            return FilterResult.CONTINUE
        }
    }.traverse(root)
    flush()
    for (field in fields.filterIsInstance<FormField.Choice>()) {
        field.other = !field.select && field.options.size > 1 && field.options.none { otherLabel.containsMatchIn(it.label) }
    }
    return AskForm(blocks, fields, hidden)
}
