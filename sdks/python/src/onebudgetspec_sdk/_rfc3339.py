"""RFC 3339 date-times as the binary reads them.

The reporter and the client's ``date-time`` format both hold a time to this one reading,
and the reporter's tests hold it to the binary's own cases
(``crates/onebudgetspec-core/tests/fixtures/measured-values.json``): a ``T``, ``t`` or space
between date and time, any number of fraction digits, a second of 60, and years 0 to 9999
of the proleptic Gregorian calendar. A report's models are ``datetime``, which holds neither
a second of 60 nor year 0, so a report carrying one is refused there, naming its field.
"""

import re
from typing import Literal

#: A date, a time with an optional fraction, and an optional offset whose seconds are
#: matched only so a time stating them is refused by name.
_DATE_TIME = re.compile(
    r"(\d{4})-(\d{2})-(\d{2})[Tt ](\d{2}):(\d{2}):(\d{2})(?:\.\d+)?"
    r"(?:([Zz])|[+-](\d{2}):(\d{2})(:\d{2}(?:\.\d+)?)?)?",
    re.ASCII,
)

#: Why a text is not a time the binary reads.
DateTimeProblem = Literal["format", "no offset", "offset seconds", "calendar"]


def _days_in(year: int, month: int) -> int:
    """The days of ``month`` in ``year``, year 0 a leap year.

    ``datetime`` cannot say, since it starts at year 1.
    """
    if month == 2:
        return 29 if year % 4 == 0 and (year % 100 != 0 or year % 400 == 0) else 28
    return 30 if month in (4, 6, 9, 11) else 31


def date_time_problem(text: str) -> DateTimeProblem | None:
    """Why ``text`` is not an RFC 3339 time as the binary reads it, or ``None``."""
    parts = _DATE_TIME.fullmatch(text)
    if parts is None:
        return "format"
    zulu, offset_hour, offset_minute, offset_seconds = parts.group(7, 8, 9, 10)
    if zulu is None and offset_hour is None:
        return "no offset"
    if offset_seconds is not None:
        return "offset seconds"
    year, month, day, hour, minute, second = (int(part) for part in parts.group(1, 2, 3, 4, 5, 6))
    in_range = (
        1 <= month <= 12
        and 1 <= day <= _days_in(year, month)
        and hour <= 23
        and minute <= 59
        and second <= 60
        and int(offset_hour or 0) <= 23
        and int(offset_minute or 0) <= 59
    )
    return None if in_range else "calendar"
