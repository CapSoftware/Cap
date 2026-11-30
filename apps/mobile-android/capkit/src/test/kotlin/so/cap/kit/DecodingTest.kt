package so.cap.kit

import java.time.Instant
import kotlinx.serialization.Serializable
import kotlinx.serialization.SerializationException
import kotlinx.serialization.builtins.nullable
import kotlinx.serialization.builtins.serializer
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Test

class DecodingTest {
    private val json = CapJson.json

    @Test
    fun numbersAndBooleansMustBeUnquotedJSON() {
        assertEquals(12.0, json.decodeFromString(NumberSerializer, "12"), 0.0)
        assertEquals(12.7, json.decodeFromString(NumberSerializer, "12.7"), 0.0)
        for (bad in listOf("\"12\"", "true", "null", "1e400", "{}")) {
            assertThrows(bad, SerializationException::class.java) {
                json.decodeFromString(NumberSerializer, bad)
            }
        }
        assertEquals(true, json.decodeFromString(StrictBooleanSerializer, "true"))
        for (bad in listOf("\"true\"", "1", "null")) {
            assertThrows(bad, SerializationException::class.java) {
                json.decodeFromString(StrictBooleanSerializer, bad)
            }
        }
        assertThrows(SerializationException::class.java) {
            json.decodeFromString(String.serializer(), "12")
        }
    }

    @Test
    fun countsRoundAndClamp() {
        assertEquals(13, json.decodeFromString(CountSerializer, "12.7"))
        assertEquals(3, json.decodeFromString(CountSerializer, "2.5"))
        assertEquals(0, json.decodeFromString(CountSerializer, "-4"))
        assertEquals(Int.MAX_VALUE, json.decodeFromString(CountSerializer, "5e12"))
        assertThrows(SerializationException::class.java) {
            json.decodeFromString(CountSerializer, "\"7\"")
        }
    }

    @Test
    fun lenientFieldsFallBackInsteadOfFailing() {
        assertEquals(Sample(), json.decodeFromString<Sample>("{}"))
        assertEquals(
            Sample(),
            json.decodeFromString<Sample>(
                """{"count":"7","duration":"x","name":null,"items":null}"""
            ),
        )
        assertEquals(
            Sample(count = 7, duration = 1.5, name = "n", items = listOf(Item("a"), Item("b"))),
            json.decodeFromString<Sample>(
                """{"count":7,"duration":1.5,"name":"n","items":[{"id":"a"},{"id":7},null,{"id":"b"}]}"""
            ),
        )
        assertThrows(SerializationException::class.java) {
            json.decodeFromString<Sample>("""{"name":7}""")
        }
        assertThrows(SerializationException::class.java) {
            json.decodeFromString<Sample>("""{"items":{}}""")
        }
    }

    @Test
    fun unknownEnumValuesUseTheirFallback() {
        assertEquals(Shade.DARK, json.decodeFromString(Shade.Lenient, "\"dark\""))
        assertEquals(Shade.LIGHT, json.decodeFromString(Shade.Lenient, "\"mauve\""))
        assertEquals("\"dark\"", json.encodeToString(Shade.Lenient, Shade.DARK))
        assertThrows(SerializationException::class.java) {
            json.decodeFromString(Shade.Lenient, "7")
        }
        assertEquals(Shade.DARK, json.decodeFromString(Shade.Strict, "\"dark\""))
        assertThrows(SerializationException::class.java) {
            json.decodeFromString(Shade.Strict, "\"mauve\"")
        }
    }

    @Test
    fun parsesISO8601DatesWithAndWithoutFractionalSeconds() {
        val expected =
            mapOf(
                "2026-10-28T09:15:00.000Z" to 1793178900.0,
                "2026-10-28T09:15:00Z" to 1793178900.0,
                "2026-10-28T09:15:00.5Z" to 1793178900.5,
                "2026-10-28T09:15:00.123456Z" to 1793178900.123456,
                "2026-10-28T09:15:00+01:00" to 1793175300.0,
                "2026-10-28T09:15:00+0100" to 1793175300.0,
                "2026-10-28T09:15:00.000+02:00" to 1793171700.0,
            )
        for ((text, seconds) in expected) {
            val date = CapJson.parseDate(text)
            assertEquals(text, seconds, date!!.epochSecond + date.nano / 1e9, 1e-6)
        }
        val rejected =
            listOf(
                "2026-10-28T09:15Z",
                "2026-10-28",
                "2026-10-28 09:15:00",
                "2026-10-28T09:15:00",
                "2026-10-28t09:15:00z",
                "20261028T091500Z",
                "2026-13-28T09:15:00Z",
            )
        for (text in rejected) {
            assertNull(text, CapJson.parseDate(text))
        }
        assertEquals(
            Instant.ofEpochSecond(1793178900),
            json.decodeFromString(InstantSerializer, "\"2026-10-28T09:15:00.000Z\""),
        )
        assertEquals(
            "\"2026-10-28T09:15:00Z\"",
            json.encodeToString(InstantSerializer, Instant.ofEpochMilli(1793178900500)),
        )
        assertThrows(SerializationException::class.java) {
            json.decodeFromString(InstantSerializer, "\"yesterday\"")
        }
    }
}

@Serializable private data class Item(val id: String)

@Serializable
private data class Sample(
    @Serializable(with = LenientCount::class) val count: Int = 0,
    @Serializable(with = LenientDuration::class) val duration: Double? = null,
    @Serializable(with = EmptyWhenNull::class) val name: String = "",
    @Serializable(with = LossyListSerializer::class) val items: List<Item> = emptyList(),
)

private object LenientCount : LenientSerializer<Int>(CountSerializer, 0)

private object LenientDuration : LenientSerializer<Double?>(NumberSerializer.nullable, null)

private object EmptyWhenNull : NullFallbackSerializer<String>(String.serializer(), "")

private enum class Shade(override val rawValue: String) : RawValue {
    LIGHT("light"),
    DARK("dark");

    object Lenient : RawValueSerializer<Shade>("Shade", entries, LIGHT)

    object Strict : RawValueSerializer<Shade>("Shade", entries)
}
