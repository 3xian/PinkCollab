package dev.pinkcollab.ui

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.mutableStateOf
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.SemanticsProperties
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.StateRestorationTester
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.test.ext.junit.runners.AndroidJUnit4
import dev.pinkcollab.data.Attention
import dev.pinkcollab.data.AttentionResponse
import dev.pinkcollab.data.session
import dev.pinkcollab.ui.theme.PinkCollabTheme
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class AttentionMetadataDeviceTest {
    @get:Rule val compose = createComposeRule()

    private fun pending(id: String, type: String, fields: JSONObject): Attention {
        val runtime = JSONObject().put("state", "waiting_input").put("pendingInputs", JSONArray().put(
            fields.put("id", id).put("type", type).put("text", "Question")))
        return requireNotNull(JSONObject("""{"id":"s","hostId":"h","cwd":"/work","title":"Test","createdAt":"","updatedAt":""}""")
            .session(runtime).attention)
    }

    private fun submit() = compose.onNodeWithText("Submit").performScrollTo().performClick()

    @Test fun confirmation_shows_its_target_and_unchanged_editor_submits_original_whitespace() {
        val attention = mutableStateOf(pending("a", "confirm", JSONObject().put("message", "Replace the config in /work?")))
        val responses = mutableListOf<AttentionResponse>()
        compose.setContent {
            PinkCollabTheme { Column(Modifier.verticalScroll(rememberScrollState())) {
                AttentionCard(attention.value, true) { responses += it }
            } }
        }
        compose.onNodeWithText("Replace the config in /work?").assertIsDisplayed()
        compose.onNodeWithText("Decline").performClick()
        val initial = "first line\n  second line\n"
        compose.runOnIdle {
            assertEquals(AttentionResponse.Confirmation("a", false), responses.single())
            attention.value = pending("b", "editor", JSONObject().put("prefill", initial))
        }
        compose.onNodeWithText(initial).assertIsDisplayed()
        submit()
        compose.onNode(hasSetTextAction()).performTextReplacement("edited")
        compose.runOnIdle { attention.value = pending("b", "editor", JSONObject().put("prefill", "refreshed")) }
        submit()
        compose.runOnIdle {
            assertEquals(AttentionResponse.Value("b", initial), responses[1])
            assertEquals(AttentionResponse.Value("b", "edited"), responses[2])
        }
    }

    @Test fun checked_rows_follow_the_host_not_initial_focus_and_actions_remain_plain() {
        val attention = pending("s1", "select", JSONObject("""{
            "options":["Build","Lint","Finish"],"optionDetails":[{}, {"description":"Static analysis"}],
            "selectionMarker":"checkbox","checkedIndices":[1],"initialIndex":0,"markableCount":2
        }"""))
        val responses = mutableListOf<AttentionResponse>()
        compose.setContent { PinkCollabTheme { AttentionCard(attention, true) { responses += it } } }
        compose.onNodeWithText("Build").assertIsOff()
        compose.onNodeWithText("Lint").assertIsOn()
        compose.onNodeWithText("Static analysis").assertIsDisplayed()
        compose.onNodeWithText("Finish").assert(SemanticsMatcher.keyNotDefined(SemanticsProperties.ToggleableState))
        compose.onNodeWithText("Lint").performClick()
        compose.runOnIdle { assertEquals(AttentionResponse.Value("s1", "Lint"), responses.single()) }
    }

    @Test fun sensitive_answers_are_masked_and_not_restored_but_other_form_fields_are() {
        val attention = mutableStateOf(pending("i", "input", JSONObject().put("secret", true).put("placeholder", "Access key")))
        val restoration = StateRestorationTester(compose)
        val responses = mutableListOf<AttentionResponse>()
        restoration.setContent {
            PinkCollabTheme { Column(Modifier.verticalScroll(rememberScrollState())) {
                AttentionCard(attention.value, true) { responses += it }
            } }
        }
        val password = compose.onNode(SemanticsMatcher.keyIsDefined(SemanticsProperties.Password))
        password.performTextInput("private-input")
        submit()
        restoration.emulateSavedInstanceStateRestore()
        submit()
        val html = "<form><label>Account<input name='account'></label><label>Key<input name='key' type='password'></label></form>"
        compose.runOnIdle {
            assertEquals(AttentionResponse.Value("i", "private-input"), responses[0])
            assertEquals(AttentionResponse.Value("i", ""), responses[1])
            attention.value = pending("f", "form", JSONObject().put("html", html))
        }
        compose.onNode(hasSetTextAction() and SemanticsMatcher.keyNotDefined(SemanticsProperties.Password)).performTextInput("workspace")
        password.performTextInput("private-form")
        submit()
        restoration.emulateSavedInstanceStateRestore()
        submit()
        compose.runOnIdle {
            val original = (responses[2] as AttentionResponse.Form).data
            val restored = (responses[3] as AttentionResponse.Form).data
            assertEquals("private-form", original.getString("key"))
            assertEquals("", restored.getString("key"))
            assertEquals("workspace", restored.getString("account"))
        }
    }
}
