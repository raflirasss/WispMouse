// The window's texts are written in Indonesian, but some names come in English: from the drivers (what the maker's own
// app calls a setting or a button function) or from Windows. These are shown in Indonesian when that is the language.
// Names gamers know in English only stay: DPI, polling rate, debounce, motion sync, ripple control, angle snapping.
export const ID: Record<string, string> = {
  // button functions
  "Back": "Kembali", "Forward": "Maju", "Play / Pause": "Putar / jeda", "Stop": "Berhenti", "Mute": "Bisukan", "Cut": "Potong", "Copy": "Salin", "Paste": "Tempel",
  "Task View": "Tampilan tugas", "Action Center": "Pusat tindakan", "Screen Snip": "Potong layar",
  "Fire key": "Tombol tembak", // also in front of "(3×, 50 ms)", see i18n.ts
  // settings of some mice, and their choices
  "Lift-off distance": "Jarak angkat (LOD)", "Lift-off kustom": "Jarak angkat kustom (LOD)", "Key debounce": "Debounce tombol", "Angle tune": "Sudut sensor", "Angle tuning": "Sudut sensor", "Optical engine": "Cara kerja sensor", "Slam click prevention": "Cegah slam click",
  "Sleep mouse": "Waktu tidur mouse", "High mode (maks. 1000 Hz)": "Mode tinggi (maks. 1000 Hz)",
  "Smooth": "Halus", "Stable": "Stabil", "High Speed": "Kecepatan tinggi", "Competitive": "Kompetitif", "Standard": "Standar", "High": "Tinggi", "Accel": "Akselerasi",
  // light effects
  "Breathing": "Napas", "Breathing 2 warna": "Napas 2 warna", "Breathing warna acak": "Napas warna acak", "Spectrum": "Spektrum",
  // errors
  "timeout": "tidak ada jawaban",
};
