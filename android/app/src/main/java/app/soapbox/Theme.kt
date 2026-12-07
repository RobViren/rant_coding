package app.soapbox

import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.size
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Typography
import androidx.compose.material3.darkColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.Font
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp

val Bg = Color(0xFF14110F)
val S1 = Color(0xFF1D1916)
val S2 = Color(0xFF27221E)
val Line = Color(0xFF3A332D)
val Ink = Color(0xFFF4EFEA)
val Muted = Color(0xFFD2C9C0)
val Dim = Color(0xFFA89D94)
val Act = Color(0xFFFF8A3D)
val OnAct = Color(0xFF1B0D03)
val ActSoft = Act.copy(alpha = 0.14f)
val CodeInk = Color(0xFFFFC59E)
val Ready = Color(0xFF5FD08B)
val Busy = Color(0xFF62B6FF)
val Rec = Color(0xFFFF5C5C)
val Off = Color(0xFF6E655E)

val Inter = FontFamily(
    Font(R.font.inter_regular),
    Font(R.font.inter_italic, style = FontStyle.Italic),
    Font(R.font.inter_medium, FontWeight.Medium),
    Font(R.font.inter_semibold, FontWeight.SemiBold),
    Font(R.font.inter_bold, FontWeight.Bold),
)
val Mono = FontFamily(
    // Regular renders too thin on a phone at small sizes, so normal weight maps to Medium.
    Font(R.font.jetbrains_mono_medium, FontWeight.Normal),
    Font(R.font.jetbrains_mono_medium, FontWeight.Medium),
    Font(R.font.jetbrains_mono_semibold, FontWeight.SemiBold),
)

private val scheme = darkColorScheme(
    primary = Act, onPrimary = OnAct, primaryContainer = Color(0xFF3A2414), onPrimaryContainer = Act, inversePrimary = Act,
    secondary = Muted, onSecondary = Bg, secondaryContainer = S2, onSecondaryContainer = Ink,
    tertiary = Muted, onTertiary = Bg, tertiaryContainer = S2, onTertiaryContainer = Ink,
    background = Bg, onBackground = Ink, surface = Bg, onSurface = Ink, surfaceVariant = S2, onSurfaceVariant = Muted,
    surfaceTint = Muted, inverseSurface = Ink, inverseOnSurface = Bg,
    error = Rec, onError = Bg, errorContainer = Color(0xFF3A1A1A), onErrorContainer = Rec,
    outline = Line, outlineVariant = Line, scrim = Color.Black,
    surfaceBright = S2, surfaceDim = Bg, surfaceContainerLowest = Bg, surfaceContainerLow = S1,
    surfaceContainer = S1, surfaceContainerHigh = S2, surfaceContainerHighest = S2,
)

private val typography = Typography().run {
    fun TextStyle.i() = copy(fontFamily = Inter)
    Typography(
        displayLarge.i(), displayMedium.i(), displaySmall.i(), headlineLarge.i(), headlineMedium.i(), headlineSmall.i(),
        titleLarge.i(), titleMedium.i(), titleSmall.i(), bodyLarge.i(), bodyMedium.i(), bodySmall.i(),
        labelLarge.i(), labelMedium.i(), labelSmall.i(),
    )
}

@Composable
fun SoapboxTheme(content: @Composable () -> Unit) = MaterialTheme(scheme, typography = typography, content = content)

@Composable
fun Ic(id: Int, desc: String?, modifier: Modifier = Modifier, tint: Color = Ink, size: Dp = 24.dp) =
    Icon(painterResource(id), desc, modifier.size(size), tint = tint)

/** Busy gets a soft halo drawn outside its bounds so dots stay aligned; Off is a hollow ring. */
@Composable
fun StatusDot(p: ProjectUi, s: UiState, size: Dp = 10.dp) {
    val c = dot(p, s)
    Box(Modifier.size(size).drawBehind {
        val r = this.size.minDimension / 2
        if (c == Busy) drawCircle(Busy.copy(alpha = 0.2f), r + 4.dp.toPx())
        if (c == Off) drawCircle(Off, r - 1.dp.toPx(), style = Stroke(2.dp.toPx())) else drawCircle(c, r)
    })
}

fun dot(p: ProjectUi, s: UiState) = when {
    s.recording == p.name -> Rec
    p.session == "Busy" || p.session == "Stopping" -> Busy
    p.session == "Idle" -> Ready
    else -> Off
}
