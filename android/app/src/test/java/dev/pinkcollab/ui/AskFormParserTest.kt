package dev.pinkcollab.ui

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class AskFormParserTest {
    @Test fun matrix_row_context_and_labels_precede_other_detection() {
        val form = parseAskForm("""
            <table>
              <tr><th>Topic</th><th>Default</th><th>Other (specify)</th><th>Notes</th></tr>
              <tr><th>Review</th><td><input type=radio name=a value=fixed aria-label=ignored></td>
                <td><input type=radio name=a value=custom></td><td>Today</td></tr>
              <tr><th>Next</th><td><input type=checkbox name=b value=1>Cell text</td>
                <td>Before<label><input type=checkbox name=b value=2>Own label</label>After</td></tr>
              <tr><th></th><th>Revised</th></tr>
              <tr><th>When</th><td><input name=when></td><td><input name=where aria-label=Where></td></tr>
            </table>
        """.trimIndent())
        val a = form.fields[0] as FormField.Choice
        val b = form.fields[1] as FormField.Choice
        assertEquals(listOf("Default", "Other (specify)"), a.options.map { it.label })
        assertEquals(listOf("fixed", "custom"), a.options.map { it.value })
        assertFalse(a.other)
        assertEquals(listOf("Cell text", "Own label"), b.options.map { it.label })
        assertTrue(b.other)
        assertEquals(listOf("Revised", "Where"), form.fields.drop(2).map { it.label })
        assertEquals(listOf(FormBlock.Text("Review · Today"), FormBlock.Control(0, 0), FormBlock.Control(0, 1),
            FormBlock.Text("Next"), FormBlock.Control(1, 0), FormBlock.Control(1, 1),
            FormBlock.Text("When"), FormBlock.Control(2), FormBlock.Control(3)), form.blocks)
    }

    @Test fun implicit_option_values_collapse_only_ecmascript_whitespace() {
        val form = parseAskForm("<select><option>\uFEFF A\u202F\u00a0B\u2028C\u200bD\u00adE\u0085F\t </option>" +
            "<option value='  A\u202FB  '> A\u202FB </option><option value=''>Empty value</option></select>")
        val options = (form.fields.single() as FormField.Choice).options
        assertEquals(listOf("A B C\u200bD\u00adE\u0085F", "  A\u202FB  ", ""), options.map { it.value })
        assertEquals(listOf("A B C\u200bD\u00adE\u0085F", "A B", "Empty value"), options.map { it.label })
    }

    @Test fun input_constraint_hints_show_only_relevant_supplied_values() {
        val fields = parseAskForm("""
            <input type=range min=-2 max=8 pattern=ignored minlength=2>
            <input minlength=2 maxlength=5 pattern="[" min=1>
            <textarea maxlength=10 pattern=ignored></textarea>
            <input type=number min=Infinity max=invalid>
            <input pattern="" minlength=-2>
        """.trimIndent()).fields
        assertEquals(listOf("Minimum: -2 · Maximum: 8", "Minimum length: 2 · Maximum length: 5 · Pattern: [",
            "Maximum length: 10", null, null), fields.map { (it as FormField.Input).constraintHint })
    }
}
