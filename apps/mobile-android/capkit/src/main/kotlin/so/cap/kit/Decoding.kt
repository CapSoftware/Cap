package so.cap.kit

import java.time.Instant
import java.time.OffsetDateTime
import java.time.format.DateTimeFormatter
import java.time.format.DateTimeParseException
import java.time.temporal.ChronoUnit
import kotlin.math.roundToInt
import kotlinx.serialization.ExperimentalSerializationApi
import kotlinx.serialization.KSerializer
import kotlinx.serialization.SerializationException
import kotlinx.serialization.builtins.ListSerializer
import kotlinx.serialization.builtins.nullable
import kotlinx.serialization.builtins.serializer
import kotlinx.serialization.descriptors.PrimitiveKind
import kotlinx.serialization.descriptors.PrimitiveSerialDescriptor
import kotlinx.serialization.descriptors.SerialDescriptor
import kotlinx.serialization.encoding.Decoder
import kotlinx.serialization.encoding.Encoder
import kotlinx.serialization.json.Json
import kotlinx.serialization.json.JsonArray
import kotlinx.serialization.json.JsonDecoder
import kotlinx.serialization.json.JsonNull
import kotlinx.serialization.json.JsonPrimitive
import kotlinx.serialization.json.doubleOrNull

object CapJson {
    val json = Json {
        ignoreUnknownKeys = true
        explicitNulls = false
        encodeDefaults = true
    }

    private val shape =
        Regex("""(\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d{1,9})?)(Z|[+-]\d{2}:?\d{2})""")

    fun parseDate(value: String): Instant? {
        val (local, offset) = shape.matchEntire(value)?.destructured ?: return null
        val zone = if (offset.length == 5) offset.replaceRange(3, 3, ":") else offset
        return try {
            OffsetDateTime.parse(local + zone).toInstant()
        } catch (_: DateTimeParseException) {
            null
        }
    }
}

interface RawValue {
    val rawValue: String
}

internal open class RawValueSerializer<E : RawValue>(
    serialName: String,
    private val cases: List<E>,
    private val unknownCase: E? = null,
) : KSerializer<E> {
    override val descriptor: SerialDescriptor =
        PrimitiveSerialDescriptor(serialName, PrimitiveKind.STRING)

    override fun serialize(encoder: Encoder, value: E) = encoder.encodeString(value.rawValue)

    override fun deserialize(decoder: Decoder): E {
        val raw = decoder.decodeString()
        return cases.firstOrNull { it.rawValue == raw }
            ?: unknownCase
            ?: throw SerializationException("Unknown ${descriptor.serialName} value")
    }
}

internal object NumberSerializer : KSerializer<Double> {
    override val descriptor: SerialDescriptor =
        PrimitiveSerialDescriptor("so.cap.kit.Number", PrimitiveKind.DOUBLE)

    override fun serialize(encoder: Encoder, value: Double) = encoder.encodeDouble(value)

    override fun deserialize(decoder: Decoder): Double {
        val primitive = decoder.asJson().decodeJsonElement() as? JsonPrimitive
        return primitive?.takeUnless { it.isString }?.doubleOrNull?.takeIf { it.isFinite() }
            ?: throw SerializationException("Expected a JSON number")
    }
}

internal object CountSerializer : KSerializer<Int> {
    override val descriptor: SerialDescriptor =
        PrimitiveSerialDescriptor("so.cap.kit.Count", PrimitiveKind.INT)

    override fun serialize(encoder: Encoder, value: Int) = encoder.encodeInt(value)

    override fun deserialize(decoder: Decoder): Int =
        NumberSerializer.deserialize(decoder).coerceIn(0.0, Int.MAX_VALUE.toDouble()).roundToInt()
}

internal object StrictBooleanSerializer : KSerializer<Boolean> {
    override val descriptor: SerialDescriptor =
        PrimitiveSerialDescriptor("so.cap.kit.Boolean", PrimitiveKind.BOOLEAN)

    override fun serialize(encoder: Encoder, value: Boolean) = encoder.encodeBoolean(value)

    override fun deserialize(decoder: Decoder): Boolean {
        val primitive = decoder.asJson().decodeJsonElement() as? JsonPrimitive
        return when (primitive?.takeUnless { it.isString }?.content) {
            "true" -> true
            "false" -> false
            else -> throw SerializationException("Expected a JSON boolean")
        }
    }
}

internal object InstantSerializer : KSerializer<Instant> {
    override val descriptor: SerialDescriptor =
        PrimitiveSerialDescriptor("so.cap.kit.Instant", PrimitiveKind.STRING)

    override fun serialize(encoder: Encoder, value: Instant) =
        encoder.encodeString(
            DateTimeFormatter.ISO_INSTANT.format(value.truncatedTo(ChronoUnit.SECONDS))
        )

    override fun deserialize(decoder: Decoder): Instant =
        CapJson.parseDate(decoder.decodeString())
            ?: throw SerializationException("Invalid ISO 8601 date")
}

internal open class LenientSerializer<T>(
    private val strict: KSerializer<T>,
    private val fallback: T,
) : KSerializer<T> {
    override val descriptor: SerialDescriptor = strict.descriptor

    override fun serialize(encoder: Encoder, value: T) = strict.serialize(encoder, value)

    // With explicitNulls off, the tree decoder calls a nullable serialiser for an absent key, and
    // decodeJsonElement then throws NoSuchElementException; the null mark is the supported check.
    @OptIn(ExperimentalSerializationApi::class)
    override fun deserialize(decoder: Decoder): T {
        val json = decoder.asJson()
        val element =
            if (descriptor.isNullable && !json.decodeNotNullMark()) JsonNull
            else json.decodeJsonElement()
        return try {
            json.json.decodeFromJsonElement(strict, element)
        } catch (_: IllegalArgumentException) {
            fallback
        }
    }
}

internal open class NullFallbackSerializer<T>(
    private val strict: KSerializer<T>,
    private val fallback: T,
) : KSerializer<T> {
    override val descriptor: SerialDescriptor = strict.descriptor

    override fun serialize(encoder: Encoder, value: T) = strict.serialize(encoder, value)

    override fun deserialize(decoder: Decoder): T {
        val json = decoder.asJson()
        val element = json.decodeJsonElement()
        return if (element is JsonNull) fallback
        else json.json.decodeFromJsonElement(strict, element)
    }
}

internal class LossyListSerializer<T>(private val element: KSerializer<T>) : KSerializer<List<T>> {
    private val strict = ListSerializer(element)

    override val descriptor: SerialDescriptor = strict.descriptor

    override fun serialize(encoder: Encoder, value: List<T>) = strict.serialize(encoder, value)

    override fun deserialize(decoder: Decoder): List<T> {
        val json = decoder.asJson()
        val items =
            when (val array = json.decodeJsonElement()) {
                is JsonNull -> return emptyList()
                is JsonArray -> array
                else -> throw SerializationException("Expected a JSON array")
            }
        return items.mapNotNull {
            try {
                json.json.decodeFromJsonElement(element, it)
            } catch (_: IllegalArgumentException) {
                null
            }
        }
    }
}

internal object LenientCountSerializer : LenientSerializer<Int>(CountSerializer, 0)

internal object LenientNullableCountSerializer :
    LenientSerializer<Int?>(CountSerializer.nullable, null)

internal object LenientNumberSerializer : LenientSerializer<Double>(NumberSerializer, 0.0)

internal object LenientNullableNumberSerializer :
    LenientSerializer<Double?>(NumberSerializer.nullable, null)

internal object LenientFalseSerializer : LenientSerializer<Boolean>(StrictBooleanSerializer, false)

internal object LenientNullableBooleanSerializer :
    LenientSerializer<Boolean?>(StrictBooleanSerializer.nullable, null)

internal object LenientNullableStringSerializer :
    LenientSerializer<String?>(String.serializer().nullable, null)

internal object EmptyWhenNullSerializer : NullFallbackSerializer<String>(String.serializer(), "")

internal object FalseWhenNullSerializer :
    NullFallbackSerializer<Boolean>(StrictBooleanSerializer, false)

private fun Decoder.asJson(): JsonDecoder =
    this as? JsonDecoder ?: throw SerializationException("Cap models decode from JSON only")
