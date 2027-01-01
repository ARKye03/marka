# Calendar

Marka shows your Google Calendar events and reminds you of them. It only reads. Google asks for an OAuth client, and you create your own; it is free and takes about five minutes.

## Create the client

In the [Google Cloud console](https://console.cloud.google.com/):

1. [Create a project](https://console.cloud.google.com/projectcreate), with any name, and select it.
2. [Enable the Google Calendar API](https://console.cloud.google.com/apis/library/calendar-json.googleapis.com).
3. Open [Google Auth platform](https://console.cloud.google.com/auth/overview) and choose **Get started**. Enter a name such as `Marka` and your email, and pick **External** as the audience.
4. Under **Audience**, choose **Publish app**, so that the status is **In production**. In **Testing**, Google ends your sign-in every 7 days.
5. Under **Clients**, create a client of type **Desktop app**. Copy its ID and secret or download the JSON file now: Google shows the secret only once.

Google may say that the app needs verification. For your own use it doesn't.

## Sign in

```sh
systemctl --user enable --now marka-cal.service
```

- In Settings → Calendar, paste the client ID and secret, save, then choose **Add account**.
- Or import the file from a terminal, then delete it:

```sh
marka-cal login --client-file ~/Downloads/client_secret_….json
```

Google warns that it **hasn't verified this app**, because the app is your own client. Choose **Advanced**, then **Go to Marka (unsafe)**, and allow access to your calendars.

Add more accounts the same way; they share the client. An account run by a company or school may block it.

## Where things are stored

- Client and sign-ins: your keyring (KWallet or GNOME Keyring), and nowhere else. With KWallet, turn on the Secret Service in its settings.
- Accounts, calendars and events: `~/.local/state/marka/calendar.json`, readable only by you.
- **Remove** in Settings, or `marka-cal logout <account>`, deletes the sign-in and the events. The client stays in the keyring.

## If something is wrong

- **Sign in again**: the sign-in expired or was revoked. If it happens every week, the app is still in **Testing**.
- Google says `invalid_client`, or you lost the secret: create a new secret or client, then use **Change client** in Settings.
