# Git would change these line endings, so the file is made here.
python3 - <<'PY'
text = '''TAX = 0.21


def invoice(subtotal):
    """The invoice as text, with señal for the currency."""
    total = subtotal * (1 + TAX)
    return "\\n".join(
        [
            f"Subtotal:  {subtotal:.2f}",
            f"Total:     {total:.2f}",
        ]
    )
'''
open("invoice.py", "w", encoding="utf-8", newline="\r\n").write(text)
PY
