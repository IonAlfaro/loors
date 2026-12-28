import { Fragment } from "react";

/** A translated text whose `<code>`, `<strong>` and `<br/>` marks are shown as such. */
export function RichText({ text }: { text: string }) {
  return text.split(/(<code>.*?<\/code>|<strong>.*?<\/strong>|<br\/>)/).map((part, index) => {
    if (part === "<br/>") return <br key={index} />;
    const mark = /^<(code|strong)>(.*)<\/\1>$/.exec(part);
    if (!mark) return <Fragment key={index}>{part}</Fragment>;
    const Tag = mark[1] as "code" | "strong";
    return <Tag key={index}>{mark[2]}</Tag>;
  });
}
