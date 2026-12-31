# Rules of this project

- Functions that get an empty list raise `ValueError("no values")`.
- Every new function is added to `__all__`, which is in alphabetical order.
- Every change adds a line at the end of `CHANGES.txt`, as `- <function>: <what it does>`.
