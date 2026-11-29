package dev.pinkcollab.ui

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.listSaver
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.unit.dp
import dev.pinkcollab.ui.theme.PrimaryButton
import org.json.JSONArray
import org.json.JSONObject

private const val Other = -1

private class FormValue(text: String, selected: List<Int>) {
    var text by mutableStateOf(text)
    var selected by mutableStateOf(selected)

    fun toggle(field: FormField.Choice, index: Int) {
        selected = if (!field.multiple) listOf(index) else if (index in selected) selected - index else selected + index
    }

    fun answer(field: FormField): Any? = when (field) {
        is FormField.Input -> if (field.disabled) null else if (field.numeric) text.toDoubleOrNull()?.takeIf { it.isFinite() } ?: text else text
        is FormField.Choice -> {
            val values = field.options.mapIndexedNotNull { i, option -> option.value.takeIf { i in selected && !option.disabled } }.distinct()
            val other = text.trim().takeIf { field.other && Other in selected && it.isNotEmpty() }
            if (field.arrayValue) JSONArray(if (other != null && other !in values) values + other else values) else other ?: values.firstOrNull()
        }
    }

    fun unavailableOther(field: FormField.Choice): Boolean {
        if (!field.other || Other !in selected) return false
        val other = text.trim()
        return other.isNotEmpty() && field.options.any { it.disabled && it.value == other } &&
            field.options.none { !it.disabled && it.value == other }
    }

    fun hint(field: FormField): String? = when (field) {
        is FormField.Input -> when {
            field.disabled -> null
            field.required && text.isBlank() -> "Requested, but you can leave this blank"
            field.numeric && text.isNotBlank() && text.toDoubleOrNull()?.isFinite() != true -> "This answer will be sent as text"
            else -> null
        }
        is FormField.Choice -> when {
            field.options.none { !it.disabled } -> null
            field.required && selected.none { index ->
                if (index == Other) text.isNotBlank() else !field.options[index].disabled
            } -> "Selection requested, but you can skip it"
            else -> null
        }
    }

    companion object {
        val saver = listSaver<FormValue, Any>(save = { listOf(it.text, it.selected.toIntArray()) },
            restore = { FormValue(it[0] as String, (it[1] as IntArray).toList()) })

        fun initial(field: FormField): FormValue = when (field) {
            is FormField.Input -> FormValue(field.value, emptyList())
            is FormField.Choice -> {
                val checked = field.options.indices.filter { field.options[it].checked }
                val selected = when {
                    field.multiple -> checked
                    checked.isNotEmpty() -> listOf(checked.last())
                    field.select -> listOfNotNull(field.options.indices.firstOrNull { !field.options[it].disabled })
                    else -> emptyList()
                }
                FormValue("", selected)
            }
        }
    }
}

@Composable
internal fun AttentionForm(html: String, enabled: Boolean, submit: (JSONObject) -> Unit) {
    val form = remember(html) { parseAskForm(html) }
    val values = form.fields.map { field ->
        if (field is FormField.Input && field.type == "password") remember { FormValue.initial(field) }
        else rememberSaveable(saver = FormValue.saver) { FormValue.initial(field) }
    }
    val canSubmit = enabled && form.fields.withIndex().none { (i, field) ->
        field is FormField.Choice && values[i].unavailableOther(field)
    }
    if (remember(form) { form.fields.any { it is FormField.Input && it.type == "password" } }) {
        Text("OMP can include form answers in its tool results. Do not enter passwords or access tokens here.",
            style = MaterialTheme.typography.bodyMedium)
    }
    form.blocks.forEach { block ->
        when (block) {
            is FormBlock.Text -> Text(block.value,
                style = if (block.heading) MaterialTheme.typography.titleMedium else MaterialTheme.typography.bodyMedium,
                fontFamily = if (block.preformatted) FontFamily.Monospace else FontFamily.SansSerif)
            is FormBlock.Image -> FormImage(block)
            is FormBlock.Control -> {
                val field = form.fields[block.field]
                val value = values[block.field]
                when (field) {
                    is FormField.Input -> {
                        val multiline = field.type == "textarea"
                        val keyboard = when (field.type) {
                            "number", "range" -> KeyboardType.Decimal
                            "email" -> KeyboardType.Email
                            "url" -> KeyboardType.Uri
                            "tel" -> KeyboardType.Phone
                            "password" -> KeyboardType.Password
                            else -> KeyboardType.Text
                        }
                        InputStateScope(secret = keyboard == KeyboardType.Password) {
                            OutlinedTextField(value.text, { value.text = it }, modifier = Modifier.fillMaxWidth(),
                                label = { Text(field.label.ifBlank { "Your answer" }) },
                                placeholder = { if (field.placeholder.isNotEmpty()) Text(field.placeholder) },
                                enabled = enabled && !field.disabled, readOnly = field.readOnly, singleLine = !multiline,
                                supportingText = field.constraintHint?.let { { Text(it) } },
                                minLines = if (multiline) 3 else 1, maxLines = if (multiline) 8 else 1,
                                keyboardOptions = KeyboardOptions(keyboardType = keyboard),
                                visualTransformation = if (keyboard == KeyboardType.Password) PasswordVisualTransformation() else VisualTransformation.None)
                        }
                    }
                    is FormField.Choice -> {
                        val i = requireNotNull(block.option)
                        val option = field.options[i]
                        OptionRow(option.label, field.multiple, i in value.selected, enabled && !option.disabled) { value.toggle(field, i) }
                        if (i == field.options.lastIndex && field.other) {
                            val otherEnabled = enabled && field.options.any { !it.disabled }
                            OptionRow("Other", field.multiple, Other in value.selected, otherEnabled) { value.toggle(field, Other) }
                            if (Other in value.selected) OutlinedTextField(value.text, { value.text = it },
                                modifier = Modifier.fillMaxWidth(), label = { Text("Other answer") }, enabled = otherEnabled, singleLine = true)
                        }
                    }
                }
                if (field !is FormField.Choice || block.option == field.options.lastIndex) {
                    if (field is FormField.Choice && value.unavailableOther(field)) {
                        Text("This option is unavailable", color = MaterialTheme.colorScheme.error)
                    } else {
                        value.hint(field)?.let { Text(it, style = MaterialTheme.typography.bodySmall) }
                    }
                }
            }
        }
    }
    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.End) {
        PrimaryButton(enabled = canSubmit, onClick = {
            val data = JSONObject(form.hidden)
            form.fields.forEachIndexed { i, field ->
                if (field.name.isNotEmpty()) values[i].answer(field)?.let { data.put(field.name, it) }
            }
            submit(data)
        }) { Text("Submit", fontFamily = FontFamily.SansSerif) }
    }
}

@Composable
private fun OptionRow(label: String, multiple: Boolean, checked: Boolean, enabled: Boolean, select: () -> Unit) {
    val control = if (multiple) Modifier.toggleable(checked, enabled = enabled, role = Role.Checkbox) { select() }
        else Modifier.selectable(checked, enabled = enabled, role = Role.RadioButton, onClick = select)
    Row(Modifier.fillMaxWidth().then(control).heightIn(min = 48.dp), verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp)) {
        if (multiple) Checkbox(checked, onCheckedChange = null, enabled = enabled)
        else RadioButton(checked, onClick = null, enabled = enabled)
        Text(label, style = MaterialTheme.typography.bodyMedium)
    }
}
