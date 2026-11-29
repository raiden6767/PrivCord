package com.duochat.app.ui

import org.robolectric.annotation.Config

/*
 * Every screen of ScreensRenderTest again on the kinds of device a feature must not break on. A new screen added to
 * ScreensRenderTest is covered on all of them automatically.
 */

/** A tablet or a Chromebook window: wide, mdpi, nothing may stretch absurdly or sit in a corner. */
@Config(sdk = [35], qualifiers = "w1000dp-h700dp-mdpi", application = android.app.Application::class)
class TabletRenderTest : ScreensRenderTest()

/** A phone held sideways: very little height, so a tall column must scroll instead of cutting off buttons. */
@Config(sdk = [35], qualifiers = "w851dp-h393dp-land-xxhdpi", application = android.app.Application::class)
class LandscapePhoneRenderTest : ScreensRenderTest()

/** A foldable's cover screen or a split-screen window: narrow, with large text on top. */
@Config(sdk = [35], qualifiers = "w280dp-h653dp-xhdpi", application = android.app.Application::class)
class NarrowWindowRenderTest : ScreensRenderTest() {
    override val fontScale = 1.3f
}

/** Accessibility "largest" font size on a small old phone (320 dp wide, mdpi density). */
@Config(sdk = [35], qualifiers = "w320dp-h480dp-mdpi", application = android.app.Application::class)
class SmallOldPhoneLargestTextRenderTest : ScreensRenderTest() {
    override val fontScale = 2.0f
}

/** A right-to-left language (Arabic): mirrored layout, icons and arrows must still make sense. */
@Config(sdk = [35], qualifiers = "ar-ldrtl-w393dp-h851dp-xxhdpi", application = android.app.Application::class)
class RtlRenderTest : ScreensRenderTest()

/** The oldest Android we support (8.0, API 26) and the newest one the test framework knows. */
@Config(sdk = [26], qualifiers = "w360dp-h640dp-xhdpi", application = android.app.Application::class)
class OldestAndroidRenderTest : ScreensRenderTest()

@Config(sdk = [36], qualifiers = "w393dp-h851dp-xxhdpi", application = android.app.Application::class)
class NewestAndroidRenderTest : ScreensRenderTest()

/** The same extra screens on the awkward devices. */
@Config(sdk = [35], qualifiers = "w320dp-h480dp-mdpi", application = android.app.Application::class)
class SmallOldPhoneLargestTextMoreRenderTest : MoreScreensRenderTest() {
    override val fontScale = 2.0f
}

@Config(sdk = [35], qualifiers = "w1000dp-h700dp-mdpi", application = android.app.Application::class)
class TabletMoreRenderTest : MoreScreensRenderTest()

@Config(sdk = [35], qualifiers = "ar-ldrtl-w393dp-h851dp-xxhdpi", application = android.app.Application::class)
class RtlMoreRenderTest : MoreScreensRenderTest()

@Config(sdk = [26], qualifiers = "w360dp-h640dp-xhdpi", application = android.app.Application::class)
class OldestAndroidMoreRenderTest : MoreScreensRenderTest()
