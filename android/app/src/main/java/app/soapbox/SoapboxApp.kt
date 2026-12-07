package app.soapbox

import android.app.Application

class SoapboxApp : Application() {
    val core by lazy { Core(this) }
}
