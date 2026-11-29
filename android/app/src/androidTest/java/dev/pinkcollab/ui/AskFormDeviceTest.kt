package dev.pinkcollab.ui

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.runtime.mutableStateOf
import androidx.compose.ui.Modifier
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.test.ext.junit.runners.AndroidJUnit4
import dev.pinkcollab.data.*
import dev.pinkcollab.ui.theme.PinkCollabTheme
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class AskFormDeviceTest {
    @get:Rule val compose = createComposeRule()

    @Test fun submitting_other_answers_does_not_choose_a_disabled_placeholder_or_enforce_hints() {
        val html = """
            <form><label>Destination<select name="dest" required>
            <option disabled selected>Choose…</option><option value="prod">Production</option></select></label>
            <label>Attempts<input type="number" name="attempts"></label>
            <label>Note<input name="note" required></label></form>
        """.trimIndent()
        val responses = mutableListOf<JSONObject>()
        compose.setContent {
            PinkCollabTheme { Column(Modifier.verticalScroll(rememberScrollState())) {
                AttentionForm(html, true) { responses += it }
            } }
        }
        compose.onNodeWithText("Choose…").assertIsSelected().assertIsNotEnabled()
        compose.onNodeWithText("Production").assertIsNotSelected()
        compose.onNodeWithText("Attempts").performScrollTo().performTextInput("unknown")
        compose.onNodeWithText("This answer will be sent as text").assertExists()
        compose.onNodeWithText("Submit").performScrollTo().performClick()
        compose.runOnIdle {
            val answer = responses.single()
            assertEquals(false, answer.has("dest"))
            assertEquals("unknown", answer.getString("attempts"))
            assertEquals("", answer.getString("note"))
        }
        compose.onNodeWithText("Production").performScrollTo().performClick()
        compose.onNodeWithText("Submit").performScrollTo().performClick()
        compose.runOnIdle { assertEquals("prod", responses.last().getString("dest")) }
    }

    @Test fun other_cannot_submit_a_disabled_option_value() {
        val html = """<form><label><input type="radio" name="plan" value="live">Live</label>
            <label><input type="radio" name="plan" value="old" disabled>Retired</label></form>"""
        val responses = mutableListOf<JSONObject>()
        compose.setContent {
            PinkCollabTheme { Column(Modifier.verticalScroll(rememberScrollState())) {
                AttentionForm(html, true) { responses += it }
            } }
        }
        compose.onNodeWithText("Other").performClick()
        compose.onNode(hasSetTextAction()).performTextReplacement("old")
        compose.onNodeWithText("Submit").assertIsNotEnabled()
        compose.onNode(hasSetTextAction()).performTextReplacement("custom")
        compose.onNodeWithText("Submit").performScrollTo().performClick()
        compose.runOnIdle { assertEquals("custom", responses.single().getString("plan")) }
    }

    @Test fun ask_shows_question_and_submits_edited_choices_as_one_answer() {
        val html = """
            <form><fieldset><legend>选择安装方式</legend>
            <label><input type="radio" name="mode" value="local" checked>本机安装</label>
            <label><input type="radio" name="mode" value="remote">远程安装</label></fieldset>
            <fieldset><legend>需要哪些检查？</legend>
            <label><input type="checkbox" name="checks" value="build" checked>编译</label>
            <label><input type="checkbox" name="checks" value="lint">静态检查</label></fieldset>
            <label>重试次数<input type="number" name="retries" value="3"></label></form>
        """.trimIndent()
        val pending = JSONObject().put("id", "form-1").put("type", "form").put("text", "OMP form").put("html", html)
        val runtime = JSONObject().put("state", "waiting_input").put("generation", "run")
            .put("pendingInputs", JSONArray().put(pending))
        val session = JSONObject("""{"id":"s","hostId":"h","cwd":"/work","title":"Ask","createdAt":"","updatedAt":""}""")
            .session(runtime)
        val attention = requireNotNull(session.attention)
        val enabled = mutableStateOf(false)
        val responses = mutableListOf<AttentionResponse>()
        compose.setContent {
            PinkCollabTheme {
                Column(Modifier.verticalScroll(rememberScrollState())) {
                    AttentionCard(attention, enabled.value) { responses += it }
                }
            }
        }
        compose.onNodeWithText("选择安装方式").performScrollTo().assertIsDisplayed()
        compose.onNodeWithText("Submit").performScrollTo().assertIsNotEnabled()
        compose.runOnIdle { enabled.value = true }
        compose.onNodeWithText("远程安装").performScrollTo().performClick()
        compose.onNodeWithText("静态检查").performScrollTo().performClick()
        compose.onNodeWithText("Submit").performScrollTo().assertIsDisplayed().performClick()
        compose.runOnIdle {
            val response = responses.single() as AttentionResponse.Form
            assertEquals("form-1", response.requestId)
            assertEquals("remote", response.data.getString("mode"))
            assertEquals(listOf("build", "lint"), response.data.getJSONArray("checks").strings())
            assertEquals(3, (response.data.get("retries") as Number).toInt())
        }
    }
}
