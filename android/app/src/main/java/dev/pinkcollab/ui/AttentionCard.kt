package dev.pinkcollab.ui

import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.ArrowForward
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.LocalSaveableStateRegistry
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.focus.FocusRequester
import androidx.compose.ui.focus.focusProperties
import androidx.compose.ui.focus.focusRequester
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.unit.dp
import dev.pinkcollab.data.*
import dev.pinkcollab.ui.theme.*

@Composable
internal fun AttentionCard(attention: Attention, enabled: Boolean, respond: (AttentionResponse) -> Unit) {
    Surface(
        modifier = Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp),
        shape = RoundedCornerShape(16.dp),
        color = MaterialTheme.colorScheme.surfaceContainerLow,
        border = BorderStroke(0.5.dp, TextHigh.copy(alpha = 0.12f)),
    ) {
        Column(
            Modifier.padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Text(
                "OMP needs your reply",
                style = MaterialTheme.typography.labelMedium,
                fontFamily = FontFamily.SansSerif,
                fontWeight = FontWeight.Medium,
                color = Amber300,
            )
            Text(
                attention.text,
                style = MaterialTheme.typography.titleMedium,
                fontFamily = FontFamily.SansSerif,
                color = TextHigh,
            )
            if (attention.type == AttentionType.Confirm && !attention.message.isNullOrEmpty()) {
                Text(attention.message, style = MaterialTheme.typography.bodyMedium, fontFamily = FontFamily.SansSerif)
            }
            when (attention.type) {
                AttentionType.Form -> key(attention.id, attention.html) {
                    AttentionForm(attention.html, enabled) { respond(AttentionResponse.Form(attention.id, it)) }
                }
                AttentionType.Select -> key(attention.id) { SelectOptions(attention, enabled, respond) }
                AttentionType.Confirm -> Row(
                    Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.End),
                ) {
                    OutlinedButton(onClick = rememberHapticOnClick { respond(AttentionResponse.Confirmation(attention.id, false)) }, enabled = enabled) {
                        Text("Decline", fontFamily = FontFamily.SansSerif)
                    }
                    PrimaryButton(onClick = { respond(AttentionResponse.Confirmation(attention.id, true)) }, enabled = enabled) {
                        Text("Confirm", fontFamily = FontFamily.SansSerif)
                    }
                }
                else -> key(attention.id, attention.type, attention.secret) {
                    val editor = attention.type == AttentionType.Editor
                    var answer by if (attention.secret) remember { mutableStateOf("") }
                        else rememberSaveable { mutableStateOf(if (editor) attention.prefill.orEmpty() else "") }
                    InputStateScope(attention.secret) {
                        val placeholder = attention.placeholder
                        OutlinedTextField(
                            answer, { answer = it },
                            label = if (placeholder.isNullOrEmpty()) { { Text("Your answer", fontFamily = FontFamily.SansSerif) } } else null,
                            placeholder = placeholder?.let { { Text(it, fontFamily = FontFamily.SansSerif) } },
                            textStyle = MaterialTheme.typography.bodyMedium.copy(fontFamily = FontFamily.SansSerif),
                            minLines = if (editor) 4 else 1,
                            singleLine = attention.secret && !editor,
                            keyboardOptions = if (attention.secret) KeyboardOptions(keyboardType = KeyboardType.Password) else KeyboardOptions.Default,
                            visualTransformation = if (attention.secret) PasswordVisualTransformation() else VisualTransformation.None,
                            modifier = Modifier.fillMaxWidth(),
                            enabled = enabled,
                            shape = RoundedCornerShape(10.dp),
                            colors = OutlinedTextFieldDefaults.colors(focusedBorderColor = Purple400,
                                unfocusedBorderColor = TextHigh.copy(alpha = 0.18f), cursorColor = Purple400),
                        )
                    }
                    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.End) {
                        PrimaryButton(onClick = { respond(AttentionResponse.Value(attention.id, answer)) }, enabled = enabled) {
                            Text("Submit", fontFamily = FontFamily.SansSerif)
                        }
                    }
                }
            }
            TextButton(
                onClick = rememberHapticOnClick { respond(AttentionResponse.Cancel(attention.id)) },
                modifier = Modifier.align(Alignment.End),
                enabled = enabled,
                colors = ButtonDefaults.textButtonColors(contentColor = TextMid),
            ) { Text("Cancel", fontFamily = FontFamily.SansSerif) }
        }
    }
}

@Composable
internal fun InputStateScope(secret: Boolean, content: @Composable () -> Unit) {
    if (secret) CompositionLocalProvider(LocalSaveableStateRegistry provides null, content = content)
    else content()
}

@Composable
private fun SelectOptions(attention: Attention, enabled: Boolean, respond: (AttentionResponse) -> Unit) {
    val markableCount = (attention.markableCount ?: attention.options.size).coerceIn(0, attention.options.size)
    val initialIndex = attention.initialIndex?.takeIf { it in attention.options.indices }
    var focusedIndex by remember { mutableStateOf<Int?>(null) }
    val activeIndex = focusedIndex ?: initialIndex ?: 0.takeIf { attention.selectionMarker != null }
    val requester = remember { FocusRequester() }
    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        attention.options.forEachIndexed { index, option ->
            val marker = attention.selectionMarker.takeIf { index < markableCount }
            val active = index == activeIndex
            val checked = index in attention.checkedIndices
            val select = rememberHapticOnClick { respond(AttentionResponse.Value(attention.id, option)) }
            val action = when (marker) {
                SelectionMarker.Radio -> Modifier.selectable(active, enabled, role = Role.RadioButton, onClick = select)
                SelectionMarker.Checkbox -> Modifier.toggleable(checked, enabled, role = Role.Checkbox) { select() }
                null -> Modifier.clickable(enabled = enabled, role = Role.Button, onClick = select)
            }
            Surface(
                shape = RoundedCornerShape(10.dp), color = Color.Transparent,
                border = if (active && enabled) BorderStroke(1.dp, Purple400)
                    else BorderStroke(0.5.dp, TextHigh.copy(alpha = if (enabled) 0.18f else 0.08f)),
            ) {
                Row(
                    Modifier.fillMaxWidth().then(if (index == initialIndex) Modifier.focusRequester(requester) else Modifier)
                        .onFocusChanged { if (it.isFocused) focusedIndex = index }
                        .focusProperties { canFocus = enabled }.then(action)
                        .heightIn(min = 48.dp).padding(horizontal = 14.dp, vertical = 12.dp),
                    horizontalArrangement = Arrangement.spacedBy(12.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    when (marker) {
                        SelectionMarker.Radio -> RadioButton(active, onClick = null, enabled = enabled)
                        SelectionMarker.Checkbox -> Checkbox(checked, onCheckedChange = null, enabled = enabled)
                        null -> Unit
                    }
                    Column(Modifier.weight(1f)) {
                        Text(option, style = MaterialTheme.typography.bodyMedium, fontFamily = FontFamily.SansSerif,
                            color = if (enabled) TextHigh else TextMid)
                        attention.optionDescriptions.getOrNull(index)?.takeIf { it.isNotEmpty() }?.let { description ->
                            Text(description, style = MaterialTheme.typography.bodySmall, fontFamily = FontFamily.SansSerif, color = TextMid)
                        }
                    }
                    if (marker == null) Icon(Icons.AutoMirrored.Outlined.ArrowForward, null,
                        modifier = Modifier.size(18.dp), tint = if (enabled) Purple400 else TextMid.copy(alpha = 0.38f))
                }
            }
        }
    }
    if (enabled && initialIndex != null) LaunchedEffect(initialIndex) { requester.requestFocus() }
}
