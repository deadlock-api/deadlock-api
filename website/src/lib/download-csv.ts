import { downloadText } from "~/lib/download-file";

export function downloadCsv(filename: string, csv: string): void {
  downloadText(filename, csv, "text/csv");
}
