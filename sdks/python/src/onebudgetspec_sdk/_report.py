"""Write a ``reported`` budget's result from inside the command that measures it.

Nothing here reads a budgets file or compares a value with a threshold: ``onebudgetspec
check`` reads the result this writes and is the only judge.
"""

import json
import math
import os
import re
from collections.abc import Iterator, Mapping, Sequence
from datetime import datetime, timedelta
from pathlib import Path
from typing import NotRequired, TypedDict

from jsonschema import Draft202012Validator, ValidationError, validators

from ._generated.schemas import REPORT_SCHEMAS

#: The environment variable naming the file a ``reported`` budget's command writes to.
RESULT_ENV = "ONEBUDGETSPEC_RESULT"


def _link_schema() -> dict[str, object]:
    """The ``Link`` definition of the generated check-report schema."""
    definitions = REPORT_SCHEMAS["check-report"].get("$defs")
    link = definitions.get("Link") if isinstance(definitions, dict) else None
    if not isinstance(link, dict):
        raise ImportError(
            "the generated check-report schema defines no Link; run 'just generate', or "
            "install the onebudgetspec-sdk release that matches the binary"
        )
    return link


def _whole_pattern(
    validator: object, pattern: str, instance: object, schema: object
) -> Iterator[ValidationError]:
    r"""``pattern`` as JSON Schema's ECMA-262 reads it: a closing ``$`` ends the string.

    Python's ``$`` also matches before a final newline, so ``"https://x.test\n"`` would pass
    a pattern the binary holds it to and refuses.
    """
    if not isinstance(instance, str):
        return
    if pattern.endswith("$") and not pattern.endswith("\\$"):
        pattern = pattern[:-1] + r"\Z"
    if re.search(pattern, instance) is None:
        yield ValidationError(f"{instance!r} does not match {pattern!r}")


#: A link's rules, as the binary's schema states them, its patterns read as ECMA-262 reads
#: them.
_LINK = validators.extend(Draft202012Validator, {"pattern": _whole_pattern})(_link_schema())


class Link(TypedDict):
    """A link of a measurement's own: an http or https ``url`` and a short ``label``."""

    url: str
    label: str


class _Result(TypedDict):
    """The one JSON object a result file holds: a finite value, and what else was given."""

    value: float
    detail: NotRequired[str]
    samples: NotRequired[list[float]]
    measured_at: NotRequired[str]
    link: NotRequired[Link]


def _number(value: object, what: str) -> float:
    """``value`` as a finite number, naming ``what`` when it is not one."""
    # A bool is an int to Python but would be written as a JSON boolean, which is no value.
    if isinstance(value, bool) or not isinstance(value, int | float):
        raise TypeError(f"a reported {what} must be a number, not {type(value).__name__}")
    if not math.isfinite(value):
        raise ValueError(f"a reported {what} must be a finite number, not {value}")
    return value


def _samples(samples: Sequence[float]) -> list[float]:
    if isinstance(samples, str | bytes) or not isinstance(samples, Sequence):
        raise TypeError(f"samples must be a sequence of numbers, not {type(samples).__name__}")
    return [_number(sample, f"sample (samples[{index}])") for index, sample in enumerate(samples)]


#: RFC 3339's date-time as the binary reads it: a ``T``, ``t`` or space between date and
#: time, any number of fraction digits, and an offset made optional, with seconds allowed,
#: so a time without one, or with one out of whole minutes, is refused by name below.
#: ``datetime.fromisoformat`` is not used, since it also reads ISO 8601's other forms and
#: normalizes what it reads.
_RFC_3339 = re.compile(
    r"(\d{4})-(\d{2})-(\d{2})[Tt ](\d{2}):(\d{2}):(\d{2})(?:\.\d+)?"
    r"(?:([Zz])|[+-](\d{2}):(\d{2})(:\d{2}(?:\.\d+)?)?)?",
    re.ASCII,
)


def _days_in(year: int, month: int) -> int:
    """The days of ``month`` in ``year`` of the proleptic Gregorian calendar.

    Year 0 is a leap year; ``datetime`` cannot say, since it starts at year 1.
    """
    if month == 2:
        return 29 if year % 4 == 0 and (year % 100 != 0 or year % 400 == 0) else 28
    return 30 if month in (4, 6, 9, 11) else 31


def _measured_at_text(text: str) -> str:
    """``text`` as given when it is an RFC 3339 time the binary reads.

    A second of 60 is among them; one with no offset or an offset out of whole minutes is
    refused by name.
    """
    parts = _RFC_3339.fullmatch(text)
    if parts is None:
        raise ValueError(f"measured_at {text!r} is not an RFC 3339 time")
    zulu, offset_hour, offset_minute, offset_seconds = parts.group(7, 8, 9, 10)
    if zulu is None and offset_hour is None:
        raise ValueError(f"measured_at {text} has no timezone; give it one, such as Z")
    if offset_seconds is not None:
        raise ValueError(
            f"measured_at {text} has an offset with seconds; RFC 3339 states an offset in "
            "whole minutes"
        )
    year, month, day, hour, minute, second = (int(part) for part in parts.group(1, 2, 3, 4, 5, 6))
    if not (
        1 <= month <= 12
        and 1 <= day <= _days_in(year, month)
        and hour <= 23
        and minute <= 59
        and second <= 60
        and int(offset_hour or 0) <= 23
        and int(offset_minute or 0) <= 59
    ):
        raise ValueError(f"measured_at {text} is not a time on the calendar")
    return text


def _measured_at(measured_at: datetime | str) -> str:
    """``measured_at`` as RFC 3339, refusing a time with no offset.

    A string is checked and written as given, every digit of its fraction kept.
    """
    if isinstance(measured_at, str):
        return _measured_at_text(measured_at)
    if not isinstance(measured_at, datetime):
        raise TypeError(f"measured_at must be a datetime, not {type(measured_at).__name__}")
    offset = measured_at.utcoffset()
    if offset is None:
        raise ValueError(f"measured_at {measured_at} has no timezone; give it one, such as UTC")
    if offset % timedelta(minutes=1):
        raise ValueError(
            f"measured_at {measured_at} has an offset of {offset}; RFC 3339 states an offset "
            "in whole minutes"
        )
    return measured_at.isoformat()


def _link(link: Mapping[str, str]) -> Link:
    """``link`` held to the schema's rules, naming the scheme of an address that breaks them."""
    if not isinstance(link, Mapping):
        raise TypeError(f"link must be a mapping of url and label, not {type(link).__name__}")
    url, label = link.get("url"), link.get("label")
    problems = sorted(error.message for error in _LINK.iter_errors(dict(link)))
    if problems:
        scheme = url.split("://", 1)[0] if isinstance(url, str) and "://" in url else None
        if scheme is not None and scheme.lower() not in ("http", "https"):
            raise ValueError(
                f"the link {url!r} has the scheme {scheme}; a link must be http or https"
            )
        raise ValueError(f"the link {dict(link)!r} is invalid: {'; '.join(problems)}")
    return {"url": str(url), "label": str(label)}


def report(
    value: float,
    detail: str | None = None,
    *,
    samples: Sequence[float] | None = None,
    measured_at: datetime | str | None = None,
    link: Mapping[str, str] | None = None,
) -> bool:
    """Report ``value``, and what else is given, as the running budget's result.

    When ``ONEBUDGETSPEC_RESULT`` is set and non-empty, the file it names is replaced by one
    JSON object, ``{"value": value}`` with ``"detail"``, ``"samples"``, ``"measured_at"`` and
    ``"link"`` beside it for each one given, and this returns ``True``. When it is unset or
    empty, nothing is written and this returns ``False``, so a test that measures behaves the
    same outside a check. Everything given is checked either way.

    Args:
        value: the one figure the check judges, whatever the samples say.
        detail: free text kept as the result's ``detail``.
        samples: every sample the measurement took, in order.
        measured_at: when the figure was really taken, with a timezone; a command that reads
            recorded telemetry states it, since its own start and end say only when it read.
        link: ``{"url": ..., "label": ...}``, an http or https address of the measurement's
            own, which wins over the budget's.

    Raises:
        TypeError: an argument is of the wrong type; nothing is written.
        ValueError: the value or a sample is not finite, the time has no timezone, or the
            link is not http or https or too long; nothing is written.
        OSError: the file could not be written.
    """
    if detail is not None and not isinstance(detail, str):
        raise TypeError(f"a reported detail must be a string, not {type(detail).__name__}")
    result: _Result = {"value": _number(value, "value")}
    if detail is not None:
        result["detail"] = detail
    if samples is not None and (checked := _samples(samples)):
        result["samples"] = checked
    if measured_at is not None:
        result["measured_at"] = _measured_at(measured_at)
    if link is not None:
        result["link"] = _link(link)
    path = os.environ.get(RESULT_ENV)
    if not path:
        return False
    Path(path).write_text(json.dumps(result), encoding="utf-8")
    return True
