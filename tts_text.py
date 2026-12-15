"""Russian text normalisation shared by the TTS workers."""

import json
import os
import re

_UNITS = [
    "ноль", "один", "два", "три", "четыре", "пять", "шесть", "семь", "восемь", "девять",
    "десять", "одиннадцать", "двенадцать", "тринадцать", "четырнадцать", "пятнадцать",
    "шестнадцать", "семнадцать", "восемнадцать", "девятнадцать",
]
_TENS = ["", "", "двадцать", "тридцать", "сорок", "пятьдесят", "шестьдесят",
         "семьдесят", "восемьдесят", "девяносто"]
_HUNDREDS = ["", "сто", "двести", "триста", "четыреста", "пятьсот", "шестьсот",
             "семьсот", "восемьсот", "девятьсот"]


def _plural(n: int, f1: str, f2: str, f5: str) -> str:
    n = abs(n) % 100
    if 11 <= n <= 19:
        return f5
    n %= 10
    if n == 1:
        return f1
    if 2 <= n <= 4:
        return f2
    return f5


def _fem(words: str) -> str:
    for a, b in ((" один", " одна"), (" два", " две")):
        if words.endswith(a):
            return words[:-len(a)] + b
    return {"один": "одна", "два": "две"}.get(words, words)


def ru_int_words(n: int) -> str:
    if n < 0:
        return "минус " + ru_int_words(-n)
    if n < 20:
        return _UNITS[n]
    if n < 100:
        t, u = divmod(n, 10)
        return _TENS[t] + (" " + _UNITS[u] if u else "")
    if n < 1000:
        h, rem = divmod(n, 100)
        return _HUNDREDS[h] + (" " + ru_int_words(rem) if rem else "")
    if n < 1_000_000:
        th, rem = divmod(n, 1000)
        head = _fem(ru_int_words(th)) + " " + _plural(th, "тысяча", "тысячи", "тысяч")
        return head + (" " + ru_int_words(rem) if rem else "")
    return " ".join(_UNITS[int(d)] for d in str(n))


_MONTHS = [
    "января", "февраля", "марта", "апреля", "мая", "июня",
    "июля", "августа", "сентября", "октября", "ноября", "декабря",
]

_DAY_ORD = {
    1: "первого", 2: "второго", 3: "третьего", 4: "четвёртого", 5: "пятого",
    6: "шестого", 7: "седьмого", 8: "восьмого", 9: "девятого", 10: "десятого",
    11: "одиннадцатого", 12: "двенадцатого", 13: "тринадцатого",
    14: "четырнадцатого", 15: "пятнадцатого", 16: "шестнадцатого",
    17: "семнадцатого", 18: "восемнадцатого", 19: "девятнадцатого",
    20: "двадцатого", 21: "двадцать первого", 22: "двадцать второго",
    23: "двадцать третьего", 24: "двадцать четвёртого", 25: "двадцать пятого",
    26: "двадцать шестого", 27: "двадцать седьмого", 28: "двадцать восьмого",
    29: "двадцать девятого", 30: "тридцатого", 31: "тридцать первого",
}

_ORD_LAST = {
    "ноль": "нулевого", "один": "первого", "два": "второго", "три": "третьего",
    "четыре": "четвёртого", "пять": "пятого", "шесть": "шестого",
    "семь": "седьмого", "восемь": "восьмого", "девять": "девятого",
    "десять": "десятого", "одиннадцать": "одиннадцатого",
    "двенадцать": "двенадцатого", "тринадцать": "тринадцатого",
    "четырнадцать": "четырнадцатого", "пятнадцать": "пятнадцатого",
    "шестнадцать": "шестнадцатого", "семнадцать": "семнадцатого",
    "восемнадцать": "восемнадцатого", "девятнадцать": "девятнадцатого",
    "двадцать": "двадцатого", "тридцать": "тридцатого", "сорок": "сорокового",
    "пятьдесят": "пятидесятого", "шестьдесят": "шестидесятого",
    "семьдесят": "семидесятого", "восемьдесят": "восьмидесятого",
    "девяносто": "девяностого", "сто": "сотого", "двести": "двухсотого",
    "триста": "трёхсотого", "четыреста": "четырёхсотого",
    "пятьсот": "пятисотого", "шестьсот": "шестисотого",
    "семьсот": "семисотого", "восемьсот": "восьмисотого",
    "девятьсот": "девятисотого",
}


def _year_genitive(year: int) -> str:
    """2026 -> «две тысячи двадцать шестого»."""
    if year == 2000:
        return "двухтысячного"
    words = ru_int_words(year).split()
    if words:
        words[-1] = _ORD_LAST.get(words[-1], words[-1])
    return " ".join(words)


def _day_ordinal(day: int) -> str:
    return _DAY_ORD.get(day, ru_int_words(day))


# Words that should sound Russian rather than letter-by-letter. Generic
# technical acronyms and common English words only; personal artists, games and
# slang live in the optional aliases.json (see aliases.example.json).
TTS_WORDS = {
    "the": "зэ", "of": "оф", "and": "энд", "you": "ю", "your": "ёр", "i": "ай",
    "youtube": "ютуб", "spotify": "спотифай", "telegram": "телеграм",
    "google": "гугл", "chrome": "хром", "discord": "дискорд", "steam": "стим",
    "wifi": "вайфай",
    "ok": "окей", "iphone": "айфон", "live": "лайв", "remix": "ремикс",
    "light": "лайт", "lights": "лайтс", "night": "найт",
    "oled": "о лед", "qd": "кью ди", "hdr": "эйч ди ар",
    "titan": "тайтан", "army": "арми", "meta": "мета", "patch": "патч",
    "update": "апдейт", "format": "формат", "review": "ревью",
    "api": "эй пи ай", "rest": "рест", "http": "эйч ти ти пи",
    "https": "эйч ти ти пи эс", "ssh": "эс эс эйч", "json": "джейсон",
    "ip": "ай пи", "ssd": "эс эс ди", "hdd": "эйч ди ди", "usb": "ю эс би",
    "cpu": "си пи ю", "gpu": "джи пи ю", "ram": "рам", "ai": "эй ай",
    "vpn": "ви пи эн", "url": "ю ар эл", "id": "ай ди",
}


def _load_tts_words_override():
    """Merge the optional `tts_words` map from aliases.json.

    Lookup mirrors the Rust resolver: current working directory first, then the
    directory containing this script. Missing or malformed files are ignored.
    """
    candidates = [
        os.path.join(os.getcwd(), "aliases.json"),
        os.path.join(os.path.dirname(os.path.abspath(__file__)), "aliases.json"),
    ]
    seen = set()
    for path in candidates:
        path = os.path.abspath(path)
        if path in seen:
            continue
        seen.add(path)
        try:
            with open(path, encoding="utf-8") as handle:
                data = json.load(handle)
        except (OSError, ValueError):
            continue
        words = data.get("tts_words")
        if isinstance(words, dict):
            return {
                str(key).strip().lower(): str(value).strip()
                for key, value in words.items()
                if str(key).strip() and str(value).strip()
            }
    return {}


TTS_WORDS.update(_load_tts_words_override())

TTS_DIGRAPHS = (
    ("tion", "шн"), ("sion", "жн"), ("ture", "чер"), ("ough", "о"),
    ("igh", "ай"), ("ind", "айнд"), ("ee", "и"), ("ea", "и"), ("oo", "у"),
    ("ou", "ау"), ("ow", "оу"), ("ai", "эй"), ("ay", "эй"), ("ey", "эй"),
    ("oi", "ой"), ("oy", "ой"), ("au", "ау"), ("ie", "ай"), ("sh", "ш"),
    ("ch", "ч"), ("th", "с"), ("ph", "ф"), ("wh", "в"), ("ck", "к"),
    ("qu", "кв"), ("ng", "нг"), ("kn", "н"), ("wr", "р"), ("gh", ""), ("dg", "дж"),
)

TTS_LETTERS = {
    "a": "а", "b": "б", "c": "к", "d": "д", "e": "е", "f": "ф", "g": "г",
    "h": "х", "i": "и", "j": "дж", "k": "к", "l": "л", "m": "м", "n": "н",
    "o": "о", "p": "п", "q": "к", "r": "р", "s": "с", "t": "т", "u": "у",
    "v": "в", "w": "в", "x": "кс", "y": "й", "z": "з",
}

# Names of single Latin letters: "2K" must sound like "два ка", "G2785S" like
# "гэ ... эс", not like a merged word.
TTS_SINGLE = {
    "a": "а", "b": "бэ", "c": "цэ", "d": "дэ", "e": "е", "f": "эф", "g": "гэ",
    "h": "эйч", "i": "ай", "j": "джей", "k": "ка", "l": "эл", "m": "эм",
    "n": "эн", "o": "о", "p": "пи", "q": "кью", "r": "эр", "s": "эс",
    "t": "ти", "u": "ю", "v": "ви", "w": "дабл ю", "x": "экс", "y": "уай",
    "z": "зэт",
}


def _tts_word(word: str) -> str:
    low = word.lower()
    if len(low) == 1 and low in TTS_SINGLE:
        return TTS_SINGLE[low]
    if low in TTS_WORDS:
        return TTS_WORDS[low]

    out, i = "", 0
    while i < len(low):
        for src, dst in TTS_DIGRAPHS:
            if low.startswith(src, i):
                out += dst
                i += len(src)
                break
        else:
            out += TTS_LETTERS.get(low[i], low[i])
            i += 1
    return out


def normalize_for_ru_silero(text: str, stress: bool = True) -> str:
    # Unicode minus and dashes.
    text = text.replace("−", "-").replace("–", "-").replace("—", ", ")

    replacements = {
        "°C": " градусов Цельсия", "°С": " градусов Цельсия", "°": " градусов ",
        "₂": " два", "₃": " три", "×": " на ",
        "&": " энд ", "%": " процентов", "€": " евро", "$": " долларов", "₽": " рублей",
    }
    for src, dst in replacements.items():
        text = text.replace(src, dst)

    # Common written abbreviations.
    abbrev = {
        "т.д.": "так далее", "т.е.": "то есть", "т.к.": "так как", "др.": "другие",
        "руб.": "рублей", "тыс.": "тысяч", "млн": "миллионов", "млрд": "миллиардов",
        "ул.": "улица", "кв.": "квартира", "пр.": "проспект",
    }
    for src, dst in abbrev.items():
        text = re.sub(re.escape(src), dst, text, flags=re.I)

    # "2026 г." is a year, not grams.
    def _year_with_g(m: re.Match) -> str:
        return _year_genitive(int(m.group(1))) + " года"

    text = re.sub(r"\b(\d{4})\s*г\.?(?![а-яА-Я])", _year_with_g, text)

    # Units right after a number: "10 км/ч" -> "10 километров в час",
    # "240 Гц" -> "240 герц", "0,03 мс" -> "0,03 миллисекунд".
    unit_forms = {
        "км/ч": ("километров в час",) * 3,
        "м/с": ("метров в секунду",) * 3,
        "км": ("километр", "километра", "километров"),
        "см": ("сантиметр", "сантиметра", "сантиметров"),
        "мм": ("миллиметр", "миллиметра", "миллиметров"),
        "мг": ("миллиграмм", "миллиграмма", "миллиграммов"),
        "кг": ("килограмм", "килограмма", "килограммов"),
        "мс": ("миллисекунда", "миллисекунды", "миллисекунд"),
        "мл": ("миллилитр", "миллилитра", "миллилитров"),
        "м": ("метр", "метра", "метров"),
        "с": ("секунда", "секунды", "секунд"),
        "ч": ("час", "часа", "часов"),
        "г": ("грамм", "грамма", "граммов"),
        "л": ("литр", "литра", "литров"),
        "вт": ("ватт", "ватта", "ватт"),
        "в": ("вольт", "вольта", "вольт"),
        "гц": ("герц", "герца", "герц"),
        "кгц": ("килогерц", "килогерца", "килогерц"),
        "мгц": ("мегагерц", "мегагерца", "мегагерц"),
        "ггц": ("гигагерц", "гигагерца", "гигагерц"),
    }
    unit_re = re.compile(
        r"(\d+(?:[.,]\d+)?)\s*"
        r"(км/ч|м/с|кгц|мгц|ггц|км|см|мм|мг|кг|мс|мл|гц|м|с|ч|г|л|вт|в)\b",
        re.I,
    )

    def _unit_repl(m: re.Match) -> str:
        number, unit = m.group(1), m.group(2).lower()
        forms = unit_forms[unit]
        whole = re.split(r"[.,]", number)[0]
        n = int(whole) if whole else 0
        if "," in number or "." in number:
            # 0,03 миллисекунды / 10,5 километра: genitive singular.
            form = forms[1]
        elif n % 100 in (11, 12, 13, 14):
            form = forms[2]
        elif n % 10 == 1:
            form = forms[0]
        elif n % 10 in (2, 3, 4):
            form = forms[1]
        else:
            form = forms[2]
        return f"{number} {form}"

    text = unit_re.sub(_unit_repl, text)

    # "7.42а" / "7.42a": keep the version suffix as a separate letter.
    text = re.sub(r"(?<=\d)[аА](?![а-яА-Я])", "a", text)
    text = re.sub(r"(?<=\d)[бБ](?![а-яА-Я])", "b", text)
    text = re.sub(r"(\d+\.\d+)([A-Za-z])", r"\1 \2", text)

    # Separate letters glued to digits: "2K" -> "2 K", "G2785S" -> "G 2785 S".
    text = re.sub(r"(?<=[A-Za-zА-Яа-я])(?=\d)", " ", text)
    text = re.sub(r"(?<=\d)(?=[A-Za-zА-Яа-я])", " ", text)

    months = "|".join(_MONTHS)

    def _date_words(m: re.Match) -> str:
        out = _day_ordinal(int(m.group(1))) + " " + m.group(2).lower()
        if m.group(3):
            out += " " + _year_genitive(int(m.group(3)))
        return out

    text = re.sub(
        r"\b(\d{1,2})\s+(" + months + r")(?:\s+(\d{4}))?",
        _date_words,
        text,
        flags=re.I,
    )

    def _date_numeric(m: re.Match) -> str:
        day, month, year = int(m.group(1)), int(m.group(2)), int(m.group(3))
        if not (1 <= day <= 31 and 1 <= month <= 12):
            return m.group(0)
        return f"{_day_ordinal(day)} {_MONTHS[month - 1]} {_year_genitive(year)}"

    text = re.sub(r"\b(\d{1,2})\.(\d{1,2})\.(\d{4})\b", _date_numeric, text)

    def _time_words(m: re.Match) -> str:
        hour, minute = int(m.group(1)), int(m.group(2))
        hour_word = _plural(hour, "час", "часа", "часов")
        if minute == 0:
            return f"{ru_int_words(hour)} {hour_word} ровно"
        minute_words = _fem(ru_int_words(minute))
        minute_word = _plural(minute, "минута", "минуты", "минут")
        return (
            f"{ru_int_words(hour)} {hour_word} "
            f"{minute_words} {minute_word}"
        )

    # Only a full two-digit 24-hour clock is a time. `1:23` / `3:42` remain
    # track positions or ratios and are handled by the generic number pass.
    text = re.sub(
        r"(?<![\d:])([01]\d|2[0-3]):([0-5]\d)(?![\d:])",
        _time_words,
        text,
    )

    def _ip_words(m: re.Match) -> str:
        return " точка ".join(ru_int_words(int(part)) for part in m.group(0).split("."))

    text = re.sub(r"\b\d{1,3}(?:\.\d{1,3}){3}\b", _ip_words, text)

    def _decimal(m: re.Match) -> str:
        sep = " точка " if m.group(2) == "." else " целых "
        frac = m.group(3)
        if frac.startswith("0"):
            frac_words = " ".join(_UNITS[int(d)] for d in frac)
        else:
            frac_words = ru_int_words(int(frac))
        return ru_int_words(int(m.group(1))) + sep + frac_words

    text = re.sub(r"(\d+)([.,])(\d+)", _decimal, text)

    def _integer(m: re.Match) -> str:
        value = int(m.group(0))
        words = ru_int_words(value)
        nxt = text[m.end():m.end() + 12].strip().lower()
        if nxt.startswith(("минут", "секунд", "тысяч")):
            words = _fem(words)
        return words

    text = re.sub(r"-?\d+", _integer, text)
    text = re.sub(r"[A-Za-z]+", lambda m: _tts_word(m.group(0)), text)

    # Silero chokes on anything outside Russian text and basic punctuation.
    text = re.sub(r"[^А-Яа-яЁё\s.,!?;:\-]", " ", text)
    text = re.sub(r"\s+", " ", text).strip()
    # Keep punctuation clean after quote/dash removal: "Привет! , сказал" ->
    # "Привет! сказал", not a stray space before a comma.
    text = re.sub(r"\s+([,.!?;:])", r"\1", text)
    text = re.sub(r"([.!?])\s*,\s*", r"\1 ", text)
    text = re.sub(r",\s*([.!?])", r"\1", text)
    text = re.sub(r"\s+", " ", text).strip()

    # Explicit stress marks for words Silero often stresses wrong. The "+"
    # goes right before the stressed vowel. Supertonic's frontend does not
    # understand this notation, so it requests stress=False.
    if stress:
        stress_words = {
            "биткоин": "битк+оин",
            "докер": "д+окер",
            "хюникс": "х+юникс",
            "рест апи": "р+ест эй пи ай",
            "компайл": "комп+айл",
        }
        for src, dst in stress_words.items():
            text = re.sub(re.escape(src), dst, text, flags=re.I)

    return text


def _run_clock_tests() -> None:
    cases = {
        "Сейчас 17:18.": "Сейчас семнадцать часов восемнадцать минут.",
        "14:00": "четырнадцать часов ровно",
        "01:01": "один час одна минута",
        "02:04": "два часа четыре минуты",
        "00:30": "ноль часов тридцать минут",
        "09:05": "девять часов пять минут",
    }
    for source, expected in cases.items():
        actual = normalize_for_ru_silero(source, stress=False)
        assert actual == expected, f"{source!r}: {actual!r} != {expected!r}"

    for position in ("1:23", "3:42"):
        actual = normalize_for_ru_silero(position, stress=False)
        assert "час" not in actual, f"{position!r} was mistaken for a clock: {actual!r}"


if __name__ == "__main__":
    _run_clock_tests()
    print("tts_text: OK")

