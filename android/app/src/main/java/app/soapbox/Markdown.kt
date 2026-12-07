package app.soapbox

import androidx.compose.foundation.background
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.AnnotatedString
import androidx.compose.ui.text.LinkAnnotation
import androidx.compose.ui.text.SpanStyle
import androidx.compose.ui.text.TextLinkStyles
import androidx.compose.ui.text.buildAnnotatedString
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.text.withLink
import androidx.compose.ui.text.withStyle
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.em
import androidx.compose.ui.unit.sp

private sealed interface Block
private data class Para(val text: String) : Block
private data class Heading(val level: Int, val text: String) : Block
private data class Item(val bullet: String, val depth: Int, val text: String) : Block
private data class Code(val text: String) : Block

private val HEADING = Regex("""^(#{1,6})\s+(.*)""")
private val ITEM = Regex("""^(\s*)([-*+]|\d+[.)])\s+(.*)""")
private val LINK = Regex("""\[([^\]]+)]\(([^)\s]+)\)""")

/** Markdown blocks claude actually writes: headings, lists, fenced code, paragraphs. Tables stay monospace as written. */
private fun blocks(md: String): List<Block> {
    val out = ArrayList<Block>()
    val para = ArrayList<String>()
    fun flush() {
        if (para.isNotEmpty()) out += Para(para.joinToString(" "))
        para.clear()
    }
    val lines = md.lines()
    var i = 0
    while (i < lines.size) {
        val l = lines[i]
        val t = l.trim()
        val h = HEADING.matchEntire(t)
        val item = ITEM.matchEntire(l)
        when {
            t.startsWith("```") -> {
                flush()
                val body = ArrayList<String>()
                while (++i < lines.size && !lines[i].trim().startsWith("```")) body += lines[i]
                out += Code(body.joinToString("\n"))
            }
            t.startsWith("|") -> {
                flush()
                val rows = arrayListOf(t)
                while (i + 1 < lines.size && lines[i + 1].trim().startsWith("|")) rows += lines[++i].trim()
                out += Code(rows.joinToString("\n"))
            }
            t.isEmpty() -> flush()
            h != null -> flush().also { out += Heading(h.groupValues[1].length, h.groupValues[2]) }
            item != null -> flush().also { out += Item(item.groupValues[2].let { if (it[0].isDigit()) it else "•" }, item.groupValues[1].length / 2, item.groupValues[3]) }
            else -> para += t
        }
        i++
    }
    flush()
    return out
}

/** Bold, italic, inline code and links. `_` only counts at word edges so snake_case survives. */
private fun inline(s: String, code: Color, link: Color): AnnotatedString = buildAnnotatedString {
    var bold = false
    var italic = false
    var i = 0
    fun word(j: Int) = j in s.indices && s[j].isLetterOrDigit()
    while (i < s.length) {
        val c = s[i]
        val m = if (c == '[') LINK.matchAt(s, i) else null
        when {
            m != null -> {
                withLink(LinkAnnotation.Url(m.groupValues[2], TextLinkStyles(SpanStyle(color = link, textDecoration = TextDecoration.Underline)))) { append(m.groupValues[1]) }
                i = m.range.last + 1
            }
            c == '`' && s.indexOf('`', i + 1) > i -> {
                val e = s.indexOf('`', i + 1)
                withStyle(SpanStyle(fontFamily = Mono, fontSize = 0.9.em, background = code, color = CodeInk)) { append(s.substring(i + 1, e)) }
                i = e + 1
            }
            s.startsWith("**", i) || s.startsWith("__", i) -> {
                if (bold) pop() else pushStyle(SpanStyle(fontWeight = FontWeight.Bold))
                bold = !bold
                i += 2
            }
            (c == '*' && (if (italic) i > 0 && !s[i - 1].isWhitespace() else i + 1 < s.length && !s[i + 1].isWhitespace())) ||
                (c == '_' && (if (italic) !word(i + 1) else !word(i - 1) && word(i + 1))) -> {
                if (italic) pop() else pushStyle(SpanStyle(fontStyle = FontStyle.Italic))
                italic = !italic
                i++
            }
            else -> append(c).also { i++ }
        }
    }
}

@Composable
fun Markdown(text: String, modifier: Modifier = Modifier) {
    val codeBg = S2
    val link = Act
    val type = MaterialTheme.typography
    val body = type.bodyMedium.copy(fontSize = 15.sp, lineHeight = 22.sp, color = Ink)
    val parsed = remember(text) { blocks(text) }
    Column(modifier, verticalArrangement = Arrangement.spacedBy(6.dp)) {
        for (b in parsed) when (b) {
            is Code -> Text(
                b.text,
                Modifier.fillMaxWidth().clip(RoundedCornerShape(8.dp)).background(codeBg).horizontalScroll(rememberScrollState()).padding(10.dp),
                fontFamily = Mono, fontSize = 13.sp, color = Ink, softWrap = false,
            )
            is Heading -> Text(inline(b.text, codeBg, link), Modifier.padding(top = 4.dp), style = if (b.level <= 2) type.titleMedium else type.titleSmall, fontWeight = FontWeight.Bold)
            is Item -> Row(Modifier.padding(start = (b.depth * 16).dp)) {
                Text(b.bullet, Modifier.width(24.dp), style = body)
                Text(inline(b.text, codeBg, link), style = body)
            }
            is Para -> Text(inline(b.text, codeBg, link), style = body)
        }
    }
}
