/**
 * Insert > Field's Date formats, as DATE field pictures, and the formatter
 * they need. The core has no clock, so the reader writes the date the
 * picture shows as the field's cached result; Word shows the current date
 * in its place when it updates the field. English names, as Word's en-US
 * Date and Time list.
 */
export const DATE_FIELD_FORMATS = ['M/d/yyyy', 'dddd, MMMM d, yyyy', 'MMMM d, yyyy', 'd MMMM yyyy', 'yyyy-MM-dd'] as const;

const DAYS = ['Sunday', 'Monday', 'Tuesday', 'Wednesday', 'Thursday', 'Friday', 'Saturday'];
const MONTHS = ['January', 'February', 'March', 'April', 'May', 'June', 'July', 'August', 'September', 'October', 'November', 'December'];

const pad = (value: number) => String(value).padStart(2, '0');

/** `date`, in local time, as Word shows it through `picture`: `d` to
 *  `dddd`, `M` to `MMMM`, `yy` and `yyyy`, with every other character
 *  literal except a letter, which throws. */
export function formatWordDate(picture: string, date: Date): string {
  const day = date.getDate();
  const month = date.getMonth();
  const year = date.getFullYear();
  const tokens: Record<string, string> = {
    d: String(day), dd: pad(day), ddd: DAYS[date.getDay()].slice(0, 3), dddd: DAYS[date.getDay()],
    M: String(month + 1), MM: pad(month + 1), MMM: MONTHS[month].slice(0, 3), MMMM: MONTHS[month],
    yy: pad(year % 100), yyyy: String(year),
  };
  return picture.replace(/[A-Za-z]+/g, (token) => {
    if (!(token in tokens)) throw new Error(`The date format ${picture} holds ${token}, which the reader does not format.`);
    return tokens[token];
  });
}
