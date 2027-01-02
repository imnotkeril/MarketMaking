/** REST base of the paper terminal. Its own module: the auth store needs it and `tmApi` imports that store. */
export const TM_API = process.env.NEXT_PUBLIC_TM_API_URL ?? "http://localhost:8086";
